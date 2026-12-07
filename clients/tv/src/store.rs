//! The files a TV app keeps in its data folder.
//!
//! A TV has no protected key store a third-party app can use (webOS has none at all), so the
//! profile with the client's private key is a plain file only this app's user may read. Every
//! write goes to a temporary file first and replaces the old one in one step, so a TV switched
//! off mid-write keeps the previous version.
use anyhow::{Context, Result};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// The profile of the paired computers, with the client's identity.
pub const PROFILE: &str = "profile.json";
/// The launcher's preferences (language, hidden apps, per-app presets).
pub const PREFS: &str = "prefs.json";
/// The stream settings of this TV.
pub const SETTINGS: &str = "settings.json";

pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// Opens (and creates) the data folder.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)
            .with_context(|| format!("Не удалось создать папку данных {}", dir.display()))?;
        restrict(&dir, 0o700);
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// The file's bytes, or none if it was never written.
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
        match fs::read(self.path(name)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).with_context(|| format!("Не удалось прочитать {name}")),
        }
    }

    /// Replaces the file in one step; only this app's user can read it.
    pub fn write(&self, name: &str, bytes: &[u8]) -> Result<()> {
        static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let target = self.path(name);
        let write = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temporary = self.path(&format!(".{name}.{}.{write}.tmp", std::process::id()));
        let mut file =
            fs::File::create(&temporary).with_context(|| format!("Не удалось записать {name}"))?;
        restrict(&temporary, 0o600);
        let written = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        if let Err(error) = written {
            let _ = fs::remove_file(&temporary);
            return Err(error).with_context(|| format!("Не удалось записать {name}"));
        }
        fs::rename(&temporary, &target).with_context(|| format!("Не удалось сохранить {name}"))
    }

    /// Moves a file that could not be read aside, so a fresh one can start; returns the copy.
    pub fn set_aside(&self, name: &str) -> Result<Option<PathBuf>> {
        let source = self.path(name);
        if !source.exists() {
            return Ok(None);
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        let copy = self.path(&format!("{name}.broken-{stamp}"));
        fs::rename(&source, &copy).with_context(|| format!("Не удалось убрать {name}"))?;
        Ok(Some(copy))
    }

    /// A subfolder for caches and reports.
    pub fn folder(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

#[cfg(unix)]
fn restrict(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(mode)) {
        log::warn!("Permissions of {} not set: {error}", path.display());
    }
}

#[cfg(not(unix))]
fn restrict(_: &Path, _: u32) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_written_file_reads_back_and_leaves_no_temporary_copy() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("data")).unwrap();
        assert_eq!(store.read(PROFILE).unwrap(), None);
        store.write(PROFILE, b"first").unwrap();
        store.write(PROFILE, b"second").unwrap();
        assert_eq!(
            store.read(PROFILE).unwrap().as_deref(),
            Some(&b"second"[..])
        );
        let names: Vec<_> = fs::read_dir(store.dir())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, [PROFILE]);
    }

    #[test]
    fn a_file_set_aside_keeps_its_bytes_under_another_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.set_aside(PREFS).unwrap(), None);
        store.write(PREFS, b"{broken").unwrap();
        let copy = store.set_aside(PREFS).unwrap().unwrap();
        assert_eq!(fs::read(copy).unwrap(), b"{broken");
        assert_eq!(store.read(PREFS).unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_reads_the_profile() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("data")).unwrap();
        store.write(PROFILE, b"key").unwrap();
        let mode = fs::metadata(store.path(PROFILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let mode = fs::metadata(store.dir()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
}
