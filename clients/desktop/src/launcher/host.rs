//! Desktop part of the launcher worker: OS-protected profile, desktop.json, viewer process.
use crate::{
    config::{settings::Settings, store},
    launcher::front::app_launch_profile,
    player,
};
use anyhow::Result;
use rustylight_app::{Client, Info};
use rustylight_launcher::{Host, Notice, Prefs};
use std::process::{Command, Stdio};

pub struct DesktopHost {
    pub hardware_hevc: bool,
}

impl Host for DesktopHost {
    fn load_client(&mut self) -> Result<Client> {
        store::load()
    }

    fn save_client(&mut self, client: &Client) -> Result<()> {
        store::save(client)
    }

    fn load_prefs(&mut self) -> Result<Prefs> {
        Ok(Settings::load()?.prefs)
    }

    fn save_prefs(&mut self, prefs: &Prefs) -> Result<()> {
        let mut settings = Settings::load()?;
        settings.prefs = prefs.clone();
        settings.save()
    }

    /// The stream runs in a separate `--viewer` process with its own window and media stack.
    fn play(
        &mut self,
        client: &mut Client,
        info: &Info,
        app: i32,
        mode: &str,
        preset: Option<i32>,
    ) -> Result<bool> {
        let settings = Settings::load()?;
        let profile = app_launch_profile(
            client.profile(),
            preset,
            settings.playback,
            self.hardware_hevc,
            Some(info),
        );
        // The viewer gets the settings the launcher resolved, so it never rereads (or fails on)
        // desktop.json and shows its messages in the launcher's language.
        let viewer = player::ViewerSettings {
            playback: settings.playback,
            language: settings.prefs.language,
        };
        let result = std::env::temp_dir().join(format!(
            "rustylight-viewer-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_millis())
        ));
        let _ = std::fs::remove_file(&result);
        // The viewer writes its output straight into the log while it runs: nothing piles up
        // in memory over a long session, and a launcher that is closed or crashes meanwhile
        // leaves the log behind instead of losing it.
        let log = open_viewer_log();
        let mut viewer_command = Command::new(std::env::current_exe()?);
        viewer_command
            .env(player::RESULT_ENV, &result)
            .args([
                "--viewer",
                &info.address,
                &app.to_string(),
                mode,
                &serde_json::to_string(&profile)?,
                &serde_json::to_string(&viewer)?,
            ])
            .stdin(Stdio::null());
        match &log {
            Some((_, file)) => {
                viewer_command
                    .stdout(file.try_clone()?)
                    .stderr(file.try_clone()?);
            }
            None => {
                viewer_command.stdout(Stdio::null()).stderr(Stdio::null());
            }
        }
        let status = {
            let _running = super::ViewerRunning::start();
            viewer_command.status()?
        };
        let log = log.map(|(path, _)| path);
        let reported = std::fs::read_to_string(&result).ok();
        let _ = std::fs::remove_file(&result);
        if status.code() == Some(player::EXIT_LAUNCHER) {
            return Ok(true);
        }
        if status.success() {
            return Ok(false);
        }
        let message = reported
            .map(|message| message.trim().to_owned())
            .filter(|message| !message.is_empty())
            .unwrap_or_else(|| {
                // No message: the viewer crashed. Its output is in the log, not in the dialog.
                let reason = match status.code() {
                    Some(code) => format!("Окно трансляции закрылось с ошибкой (код {code})."),
                    None => "Окно трансляции аварийно завершилось.".to_owned(),
                };
                match log {
                    Some(path) => format!("{reason} Журнал: {}", path.display()),
                    None => reason,
                }
            });
        anyhow::bail!("{message}")
    }

    fn reset_client(&mut self) -> Result<()> {
        let copy = store::reset()?;
        eprintln!("Profile reset; the previous one is kept at {copy}");
        Ok(())
    }

    fn reset_prefs(&mut self) -> Result<()> {
        if let Some(copy) = Settings::reset()? {
            eprintln!(
                "Settings reset; the previous file is kept at {}",
                copy.display()
            );
        }
        Ok(())
    }

    fn startup_notice(&mut self) -> Option<Notice> {
        crate::config::settings::take_load_notice()
    }

    fn cover_cache(&self) -> Option<std::path::PathBuf> {
        store::directory()
            .ok()
            .map(|directory| directory.join("covers"))
    }
}

/// The log the viewer writes its output into, for a crash report: `logs/viewer-last.log`. The
/// one before it stays as `viewer-previous.log`, so a session that went well does not erase
/// the one a user wants to report.
fn open_viewer_log() -> Option<(std::path::PathBuf, std::fs::File)> {
    let directory = crate::player::diagnostics::directory().ok()?;
    let path = directory.join("viewer-last.log");
    let opened = std::fs::create_dir_all(&directory).and_then(|()| {
        if path.exists() {
            std::fs::rename(&path, directory.join("viewer-previous.log"))?;
        }
        std::fs::File::create(&path)
    });
    match opened {
        Ok(file) => Some((path, file)),
        Err(error) => {
            eprintln!("Viewer log not opened: {error}");
            None
        }
    }
}
