//! The Android part of the launcher's worker: the profile store and the player activity.
use super::{SESSION, bridge::*, settings::*};
use crate::session_result::start_session;
use anyhow::Result;
use rustylight_app::{Client, Info};
use rustylight_launcher::{Host, Notice, Prefs, lenient};

pub(super) struct AndroidHost {
    pub(super) bridge: Bridge,
    /// The profile's write counter when this host last read or wrote it.
    pub(super) seen: Option<i64>,
}

impl Host for AndroidHost {
    fn load_client(&mut self) -> Result<Client> {
        // Read the counter first: a write after it is noticed by the next check.
        let generation = self.bridge.profile_generation().ok();
        let client = Client::new(self.bridge.read_profile()?.as_deref())?;
        self.seen = generation;
        Ok(client)
    }

    fn save_client(&mut self, client: &Client) -> Result<()> {
        let before = self.bridge.profile_generation().ok();
        self.bridge.write_profile(&client.snapshot()?)?;
        let after = self.bridge.profile_generation().ok();
        // Only this write happened: the file is what this host holds.
        if self.seen == before && before.zip(after).is_some_and(|(a, b)| b == a + 1) {
            self.seen = after;
        }
        Ok(())
    }

    fn client_changed(&mut self) -> bool {
        self.bridge
            .profile_generation()
            .is_ok_and(|generation| Some(generation) != self.seen)
    }

    fn cover_cache(&self) -> Option<std::path::PathBuf> {
        match self.bridge.cache_dir() {
            Ok(directory) => Some(std::path::PathBuf::from(directory).join("covers")),
            Err(error) => {
                log::warn!("No cache folder for covers: {error:#}");
                None
            }
        }
    }

    fn load_prefs(&mut self) -> Result<Prefs> {
        let read = lenient::from_slice::<Prefs>(
            self.bridge.string(jni::jni_str!("readPrefs"))?.as_bytes(),
        );
        if !read.is_clean() {
            log::warn!(
                "Launcher preferences replaced by defaults: {}",
                read.dropped.join(", ")
            );
        }
        Ok(read.value)
    }

    fn reset_client(&mut self) -> Result<()> {
        let copy = self.bridge.string(jni::jni_str!("resetProfile"))?;
        log::warn!("Launcher profile reset, previous copy: {copy}");
        Ok(())
    }

    fn reset_prefs(&mut self) -> Result<()> {
        let copies = self.bridge.string(jni::jni_str!("resetPrefs"))?;
        log::warn!("Launcher settings reset, copies in {copies}");
        Ok(())
    }

    fn startup_notice(&mut self) -> Option<Notice> {
        let copy = self
            .bridge
            .string(jni::jni_str!("takeProfileNotice"))
            .inspect_err(|error| log::warn!("Could not read the profile notice: {error:#}"))
            .ok()?;
        (!copy.is_empty()).then_some(Notice {
            message: "Профиль не прочитан и начат заново. Копия старого профиля:",
            detail: copy,
        })
    }

    fn save_prefs(&mut self, prefs: &Prefs) -> Result<()> {
        self.bridge
            .put_string(jni::jni_str!("writePrefs"), &serde_json::to_string(prefs)?)
    }

    /// The stream runs in `PlayerActivity`; it reports back through `Native.sessionFinished`.
    fn play(
        &mut self,
        _: &mut Client,
        info: &Info,
        app: i32,
        mode: &str,
        preset: Option<i32>,
    ) -> Result<bool> {
        // Only the fields a preset changes; PlayerActivity merges them over the saved settings.
        let overrides = match preset.and_then(|index| PRESETS.get(usize::try_from(index).ok()?)) {
            Some((_, resolution, fps, bitrate, codec)) => serde_json::json!({
                "resolution": resolution, "fps": fps, "bitrateMbps": bitrate, "codec": codec,
            })
            .to_string(),
            None => "{}".to_owned(),
        };
        start_session(
            &SESSION,
            |id| {
                self.bridge
                    .start_session(id, &info.address, app, mode, &overrides)
            },
            |error| {
                // Reported on the player's thread; the launcher shows it on its own.
                if let Err(failure) =
                    rustylight_launcher::slint::invoke_from_event_loop(move || {
                        rustylight_launcher::session_ended(error)
                    })
                {
                    log::warn!("Session result not shown: {failure}");
                }
            },
        )?;
        Ok(false)
    }
}
