//! Shared launcher of every Rustylight client: the wall of computers and apps, pairing,
//! stream profiles and settings, drawn with Slint from `ui/app.slint`.
//!
//! A platform supplies a [`Host`] (worker thread: storage and starting a session) and a
//! [`Front`] (UI thread: profile and settings pages), then calls [`run`].
slint::include_modules!();

mod backend;
mod binding;
mod launcher;
pub mod lenient;
pub mod locale;
mod qr;
mod rustyshine;
pub mod settings;
pub use rustyshine::ExtensionPrefs;

pub use backend::{Host, Notice, SaveJob, Sender, Update};
pub use binding::{
    Config, Controller, Discover, back, controller, on_text_entry, run, session_ended,
};
pub use launcher::Command;
pub use slint;

/// The desktop entry of the client on Linux: its windows carry this name.
#[cfg(target_os = "linux")]
pub const LINUX_APP_ID: &str = "dev.rustylight.client";

use locale::Language;
use rustylight_app::{Info, Profile};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Launcher preferences kept by the platform next to its own settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub language: Language,
    hidden: BTreeMap<String, BTreeSet<i32>>,
    autostart: BTreeMap<String, i32>,
    /// Stream preset chosen for a single app, by host id and app id.
    #[serde(deserialize_with = "app_keyed")]
    profiles: BTreeMap<String, BTreeMap<i32, i32>>,
    /// Hosts whose apps are listed by name instead of the host's own order.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    sorted: BTreeSet<String>,
}

/// Read app ids that JSON stores as object keys, i.e. as strings.
///
/// serde turns a string key into `i32` only when the map is read straight from JSON. Under
/// `#[serde(flatten)]` (the desktop `Settings`) the key stays a string and `BTreeMap<i32, _>`
/// rejects it, which made every saved per-app preset break loading the settings.
fn app_keyed<'de, D>(deserializer: D) -> Result<BTreeMap<String, BTreeMap<i32, i32>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = BTreeMap::<String, BTreeMap<String, i32>>::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .map(|(host, apps)| {
            // A key that is not an app id is dropped rather than failing the whole file.
            let apps = apps
                .into_iter()
                .filter_map(|(app, preset)| Some((app.parse().ok()?, preset)))
                .collect();
            (host, apps)
        })
        .filter(|(_, apps): &(String, BTreeMap<i32, i32>)| !apps.is_empty())
        .collect())
}

impl Prefs {
    pub fn is_hidden(&self, host: &str, app: i32) -> bool {
        self.hidden
            .get(host)
            .is_some_and(|apps| apps.contains(&app))
    }

    pub fn set_hidden(&mut self, host: &str, app: i32, hidden: bool) {
        if hidden {
            self.hidden.entry(host.to_owned()).or_default().insert(app);
        } else if let Some(apps) = self.hidden.get_mut(host) {
            apps.remove(&app);
        }
    }

    pub fn autostart(&self, host: &str) -> Option<i32> {
        self.autostart.get(host).copied()
    }

    pub fn set_autostart(&mut self, host: &str, app: Option<i32>) {
        if let Some(app) = app {
            self.autostart.insert(host.to_owned(), app);
        } else {
            self.autostart.remove(host);
        }
    }

    /// Drop everything kept for a computer the user removed: hidden apps, autostart and presets.
    pub fn forget_host(&mut self, host: &str) {
        self.hidden.remove(host);
        self.autostart.remove(host);
        self.profiles.remove(host);
        self.sorted.remove(host);
    }

    pub fn is_sorted(&self, host: &str) -> bool {
        self.sorted.contains(host)
    }

    pub fn set_sorted(&mut self, host: &str, sorted: bool) {
        if sorted {
            self.sorted.insert(host.to_owned());
        } else {
            self.sorted.remove(host);
        }
    }

    /// Preset of [`Front::presets`] used for this app instead of the general profile.
    pub fn app_preset(&self, host: &str, app: i32) -> Option<i32> {
        self.profiles.get(host)?.get(&app).copied()
    }

    pub fn set_app_preset(&mut self, host: &str, app: i32, preset: Option<i32>) {
        match preset {
            Some(preset) => {
                self.profiles
                    .entry(host.to_owned())
                    .or_default()
                    .insert(app, preset);
            }
            None => {
                if let Some(apps) = self.profiles.get_mut(host) {
                    apps.remove(&app);
                    if apps.is_empty() {
                        self.profiles.remove(host);
                    }
                }
            }
        }
    }
}

/// What the stream profile and settings pages may know about the launcher.
pub struct Context<'a> {
    pub language: Language,
    /// Paired computers that answered the last probe.
    pub hosts: &'a [Info],
    pub sender: &'a Sender,
}

/// Platform part of the UI thread: stream profile, settings and their saving.
pub trait Front {
    fn is_tv(&self) -> bool {
        false
    }

    /// The profile line shown on tiles and in the hero, e.g. "1920 × 1080 · 60 Гц · H.264".
    /// `preset` is the app's own preset, if it has one.
    fn subtitle(&self, info: Option<&Info>, language: Language, preset: Option<i32>) -> String;
    /// Names of the presets an app can use instead of the general profile.
    fn presets(&self, _language: Language) -> Vec<String> {
        vec![]
    }
    fn stream(&self, cx: &Context) -> StreamView;
    fn sections(&self, cx: &Context) -> Vec<SettingSection>;
    /// Once, when the stored state is loaded: background work such as the daily look for a
    /// newer release may start here.
    fn started(&mut self, _cx: &Context) {}
    fn pick_preset(&mut self, index: i32);
    fn set_choice(&mut self, key: &str, index: i32);
    fn set_flag(&mut self, key: &str, value: bool);
    fn set_level(&mut self, key: &str, value: f32);
    /// A settings button. An error becomes the status line.
    fn action(&mut self, key: &str, cx: &Context) -> anyhow::Result<()>;
    /// Language of the draft; the UI switches immediately.
    fn language(&self) -> Language;
    fn dirty(&self) -> bool;
    /// Validates the draft and returns the work that persists it on the worker thread.
    fn save(&mut self) -> anyhow::Result<SaveJob>;
    /// Called with the stored state at start and after every save.
    fn load(&mut self, profile: Profile, record_metrics: bool, prefs: &Prefs);
    /// Native resolution and refresh rate of the display, when the platform reports them.
    fn display(&mut self, _size: (u32, u32), _rate: Option<u32>) {}
    /// Lets background work sent as [`Update::Front`] reach the concrete front.
    fn any(&mut self) -> &mut dyn std::any::Any;
    /// Extra actions of an app tile menu as (label, key), e.g. a home screen shortcut.
    fn app_menu(&self, _language: Language) -> Vec<(String, String)> {
        vec![]
    }
    fn app_action(&mut self, _key: &str, _target: &AppTarget) -> anyhow::Result<()> {
        Ok(())
    }
    /// The launcher is not what the user looks at, though its timers run: a stream it
    /// started plays in a window of its own. Discovery and status checks wait until it ends.
    fn in_background(&self) -> bool {
        false
    }
}

/// The app a tile menu action applies to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppTarget {
    pub address: String,
    pub host_id: String,
    pub app: i32,
    pub title: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_forgotten_host_leaves_no_preferences_behind() {
        let mut prefs = Prefs::default();
        prefs.set_hidden("gone", 4, true);
        prefs.set_autostart("gone", Some(7));
        prefs.set_app_preset("gone", 7, Some(1));
        prefs.set_autostart("kept", Some(2));
        prefs.forget_host("gone");
        assert!(!prefs.is_hidden("gone", 4));
        assert_eq!(prefs.autostart("gone"), None);
        assert_eq!(prefs.app_preset("gone", 7), None);
        assert_eq!(prefs.autostart("kept"), Some(2));
    }

    #[test]
    fn hidden_apps_and_autostart_are_scoped_to_host_id() {
        let mut prefs = Prefs::default();
        prefs.set_hidden("first", 4, true);
        assert!(prefs.is_hidden("first", 4));
        assert!(!prefs.is_hidden("second", 4));
        prefs.set_hidden("first", 4, false);
        assert!(!prefs.is_hidden("first", 4));
        prefs.set_autostart("first", Some(7));
        assert_eq!(prefs.autostart("first"), Some(7));
        prefs.set_autostart("first", None);
        assert_eq!(prefs.autostart("first"), None);
    }

    #[test]
    fn old_desktop_settings_keys_still_read() {
        let prefs: Prefs = serde_json::from_str(
            r#"{"language":"english","hidden":{"h":[2]},"autostart":{"h":3},"playback":{}}"#,
        )
        .unwrap();
        assert_eq!(prefs.language, Language::from_code("en").unwrap());
        assert!(prefs.is_hidden("h", 2));
        assert_eq!(prefs.autostart("h"), Some(3));
    }
}
