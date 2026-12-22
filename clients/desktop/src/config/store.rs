use anyhow::Result;
use rustylight_app::Client;

pub fn load() -> Result<Client> {
    let state = platform::read()?;
    Client::new(state.as_deref())
}
pub fn save(client: &Client) -> Result<()> {
    platform::write(&client.snapshot()?)
}

/// Linux has no profiles from before the last session kept its options.
#[cfg(any(windows, target_os = "macos", test))]
fn needs_parity_backup(previous: &[u8]) -> Result<bool> {
    let document: serde_json::Value = serde_json::from_slice(previous)?;
    Ok(!document
        .as_object()
        .is_some_and(|profile| profile.contains_key("last_options")))
}

pub fn launcher_lock() -> Result<std::fs::File> {
    use anyhow::Context;
    try_launcher_lock()?.context("Rustylight уже открыт для этого профиля")
}

pub fn try_launcher_lock() -> Result<Option<std::fs::File>> {
    lock_directory(&directory()?)
}

/// `<file>.bad-<unix time>` next to `path`, not taken yet.
pub fn aside_path(path: &std::path::Path) -> std::path::PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let name = path
        .file_name()
        .map_or_else(|| "file".into(), |name| name.to_string_lossy().into_owned());
    let mut candidate = path.with_file_name(format!("{name}.bad-{stamp}"));
    let mut index = 1;
    while candidate.exists() {
        candidate = path.with_file_name(format!("{name}.bad-{stamp}-{index}"));
        index += 1;
    }
    candidate
}

/// Renames `path` to [`aside_path`]; `None` when there was nothing to move.
pub fn move_aside(path: &std::path::Path) -> Result<Option<std::path::PathBuf>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    let target = aside_path(path);
    std::fs::rename(path, &target)?;
    Ok(Some(target))
}

/// Keeps a copy of the stored profile and removes it, so the next [`load`] creates a new
/// identity. Returns where the copy is, for the user.
pub fn reset() -> Result<String> {
    platform::reset()
}

pub fn directory() -> Result<std::path::PathBuf> {
    use anyhow::Context;
    // On a Mac the profile is in the Keychain, one for the user, whatever the folder.
    #[cfg(not(target_os = "macos"))]
    let custom = std::env::var_os("RUSTYLIGHT_PROFILE_DIR").map(std::path::PathBuf::from);
    #[cfg(target_os = "macos")]
    let custom: Option<std::path::PathBuf> = None;
    custom
        .or_else(|| dirs::data_local_dir().map(|d| d.join("Rustylight")))
        .context("Нет каталога данных приложения")
}

fn lock_directory(directory: &std::path::Path) -> Result<Option<std::fs::File>> {
    use std::fs::TryLockError;
    std::fs::create_dir_all(directory)?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("launcher.lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

#[cfg(test)]
mod launcher_tests {
    #[test]
    fn only_one_launcher_per_profile_until_exit() {
        let first = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let lock = super::lock_directory(first.path()).unwrap().unwrap();
        assert!(super::lock_directory(first.path()).unwrap().is_none());
        assert!(super::lock_directory(other.path()).unwrap().is_some());
        drop(lock);
        assert!(super::lock_directory(first.path()).unwrap().is_some());
    }

    #[test]
    fn a_legacy_session_needs_a_copy_before_migration() {
        assert!(super::needs_parity_backup(br#"{"profile":{},"last":null}"#).unwrap());
        assert!(
            !super::needs_parity_backup(br#"{"profile":{},"last":null,"last_options":{}}"#)
                .unwrap()
        );
    }
}

#[cfg(windows)]
mod platform {
    use anyhow::{Context, Result, ensure};
    use std::io::{ErrorKind, Write};
    use std::path::PathBuf;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    fn path() -> Result<PathBuf> {
        Ok(match std::env::var_os("RUSTYLIGHT_PROFILE_DIR") {
            Some(path) => PathBuf::from(path),
            None => dirs::data_local_dir()
                .context("Нет папки профиля")?
                .join("Rustylight"),
        }
        .join("profile.dpapi"))
    }
    pub(super) fn read() -> Result<Option<Vec<u8>>> {
        match std::fs::read(path()?) {
            Ok(data) => Ok(Some(crypt(&data, false)?)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    pub(super) fn write(data: &[u8]) -> Result<()> {
        let path = path()?;
        let parent = path.parent().context("Некорректный путь")?;
        std::fs::create_dir_all(parent)?;
        backup_legacy(&path, parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(&crypt(data, true)?)?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    }
    pub(super) fn reset() -> Result<String> {
        Ok(match super::move_aside(&path()?)? {
            Some(copy) => copy.display().to_string(),
            None => String::new(),
        })
    }
    fn backup_legacy(path: &std::path::Path, parent: &std::path::Path) -> Result<()> {
        let backup = parent.join("profile-pre-parity.dpapi");
        if backup.try_exists()? {
            return Ok(());
        }
        let previous = match std::fs::read(path) {
            Ok(previous) => previous,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        if super::needs_parity_backup(&crypt(&previous, false)?)? {
            let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
            temporary.write_all(&previous)?;
            temporary.as_file().sync_all()?;
            match temporary.persist_noclobber(backup) {
                Ok(_) => {}
                Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
    fn crypt(data: &[u8], protect: bool) -> Result<Vec<u8>> {
        use std::ptr::{null, null_mut};
        ensure!(!data.is_empty(), "Пустой профиль");
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len().try_into()?,
            pbData: data.as_ptr().cast_mut(),
        };
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: DPAPI reads the input blob synchronously and allocates the returned buffer with LocalAlloc.
        let ok = unsafe {
            if protect {
                CryptProtectData(
                    &input,
                    null(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    null_mut(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            }
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error()).context("Windows DPAPI");
        }
        // SAFETY: Successful DPAPI call provides cbData initialized bytes; copy before releasing its allocation.
        let result =
            unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
        unsafe {
            LocalFree(out.pbData.cast());
        }
        Ok(result)
    }
    #[cfg(test)]
    mod tests {
        #[test]
        fn dpapi_round_trip_and_truncation() {
            let secret = b"disposable test data";
            let blob = super::crypt(secret, true).unwrap();
            assert_ne!(&blob, secret);
            assert_eq!(super::crypt(&blob, false).unwrap(), secret);
            assert!(super::crypt(&blob[..6], false).is_err());
        }

        #[test]
        fn legacy_backup_is_encrypted_and_keeps_the_original_version() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("profile.dpapi");
            let old = br#"{"profile":{"hevc":true},"last":null}"#;
            let original = super::crypt(old, true).unwrap();
            std::fs::write(&path, &original).unwrap();
            super::backup_legacy(&path, dir.path()).unwrap();
            let backup = dir.path().join("profile-pre-parity.dpapi");
            assert_eq!(std::fs::read(&backup).unwrap(), original);
            std::fs::write(
                &path,
                super::crypt(br#"{"profile":{},"last":null}"#, true).unwrap(),
            )
            .unwrap();
            super::backup_legacy(&path, dir.path()).unwrap();
            assert_eq!(std::fs::read(backup).unwrap(), original);
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use anyhow::Result;
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };
    const SERVICE: &str = "dev.rustylight.client";
    pub(super) fn reset() -> Result<String> {
        let Some(previous) = read()? else {
            return Ok(String::new());
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        let account = format!("profile-bad-{stamp}");
        set_generic_password(SERVICE, &account, &previous)?;
        delete_generic_password(SERVICE, "profile")?;
        Ok(format!("Keychain: {SERVICE} / {account}"))
    }
    pub(super) fn read() -> Result<Option<Vec<u8>>> {
        match get_generic_password(SERVICE, "profile") {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.code() == -25300 => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    pub(super) fn write(data: &[u8]) -> Result<()> {
        match get_generic_password(SERVICE, "profile-pre-parity") {
            Ok(_) => {}
            Err(error) if error.code() == -25300 => {
                if let Some(previous) = read()?
                    && super::needs_parity_backup(&previous)?
                {
                    set_generic_password(SERVICE, "profile-pre-parity", &previous)?;
                }
            }
            Err(error) => return Err(error.into()),
        }
        Ok(set_generic_password(SERVICE, "profile", data)?)
    }
}

/// Linux: a file only the user can read, like the keys of SSH. A secret service (GNOME Keyring,
/// KWallet) is not there in every session: Steam Deck's gaming mode has none.
#[cfg(target_os = "linux")]
mod platform {
    use anyhow::{Context, Result, ensure};
    use std::io::{ErrorKind, Write};
    use std::os::unix::fs::DirBuilderExt;
    use std::path::{Path, PathBuf};

    fn path() -> Result<PathBuf> {
        Ok(super::directory()?.join("profile.json"))
    }
    pub(super) fn read() -> Result<Option<Vec<u8>>> {
        match std::fs::read(path()?) {
            Ok(data) => Ok(Some(data)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
    pub(super) fn write(data: &[u8]) -> Result<()> {
        write_to(&path()?, data)
    }
    pub(super) fn reset() -> Result<String> {
        Ok(match super::move_aside(&path()?)? {
            Some(copy) => copy.display().to_string(),
            None => String::new(),
        })
    }
    fn write_to(path: &Path, data: &[u8]) -> Result<()> {
        ensure!(!data.is_empty(), "Пустой профиль");
        let parent = path.parent().context("Некорректный путь")?;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        // Created with mode 0600 (tempfile), and the rename keeps it.
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(data)?;
        temporary.as_file().sync_all()?;
        temporary.persist(path)?;
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use std::os::unix::fs::PermissionsExt;

        #[test]
        fn only_the_user_can_read_the_profile() {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("Rustylight/profile.json");
            super::write_to(&path, b"first").unwrap();
            super::write_to(&path, b"second").unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"second");
            let mode = |path: &std::path::Path| {
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777
            };
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().unwrap()), 0o700);
            assert!(super::write_to(&path, b"").is_err());
        }
    }
}
