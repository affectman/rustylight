//! Desktop part of the launcher: stream profile, settings pages and update check.
mod presets;
mod settings_page;
mod stream_page;
#[cfg(test)]
mod tests;

pub use presets::app_launch_profile;

use crate::{
    config::settings::{Playback, Settings},
    launcher::{reports, updates},
    media::video::Caps,
};
use anyhow::Result;
use rustylight_app::{Info, Profile};
use rustylight_launcher::{
    Context, Front, Prefs, SaveJob, SettingSection, StreamView, Update, locale::Language, settings,
};
use settings_page::{FIELDS, open_reports, unknown};
use std::{any::Any, thread};

#[derive(Clone, Copy, PartialEq)]
struct Draft {
    profile: Profile,
    record_metrics: bool,
    playback: Playback,
    language: Language,
}

#[derive(Default)]
enum ReleaseStatus {
    #[default]
    Idle,
    Checking,
    Checked(Result<Option<updates::Release>>),
}

/// Sending the session reports to their computers, started from the settings.
#[derive(Default)]
enum ReportsStatus {
    #[default]
    Idle,
    Sending,
    /// What it came to, sentence by sentence, each a message of the catalog.
    Done(Vec<String>),
}

pub struct DesktopFront {
    saved: Draft,
    draft: Draft,
    /// The draft being saved: what the user changes meanwhile stays in the draft.
    pending: Option<Draft>,
    caps: Caps,
    discord_configured: bool,
    native_size: Option<(u32, u32)>,
    native_rate: Option<u32>,
    release_feed: Option<url::Url>,
    release: ReleaseStatus,
    reports: ReportsStatus,
    /// No settings were stored yet: the stream profile is fitted to this computer's screen
    /// when the launcher learns it.
    first_start: bool,
}

impl DesktopFront {
    pub fn new(settings: &Settings, caps: Caps) -> Self {
        let saved = Draft {
            profile: Profile::default(),
            record_metrics: false,
            playback: settings.playback,
            language: settings.prefs.language,
        };
        let (release_feed, release) = match updates::configured_feed() {
            Ok(feed) => (feed, ReleaseStatus::Idle),
            Err(error) => (None, ReleaseStatus::Checked(Err(error))),
        };
        Self {
            saved,
            draft: saved,
            pending: None,
            caps,
            discord_configured: crate::extras::discord::application_id().is_some(),
            native_size: None,
            native_rate: None,
            release_feed,
            release,
            reports: ReportsStatus::Idle,
            first_start: false,
        }
    }

    /// A launcher that found no stored settings fits the stream profile to the screen.
    pub fn starting_fresh(mut self, first_start: bool) -> Self {
        self.first_start = first_start;
        self
    }

    fn tr<'a>(&self, source: &'a str) -> &'a str {
        self.draft.language.text(source)
    }
}

impl Front for DesktopFront {
    fn subtitle(&self, info: Option<&Info>, language: Language, preset: Option<i32>) -> String {
        self.stream_subtitle(info, language, preset)
    }

    fn presets(&self, language: Language) -> Vec<String> {
        ["Работа", "Игра 120", "Экономно"]
            .iter()
            .map(|name| language.text(name).to_owned())
            .collect()
    }

    fn stream(&self, cx: &Context) -> StreamView {
        self.stream_view(cx)
    }

    fn sections(&self, _: &Context) -> Vec<SettingSection> {
        self.settings_sections()
    }

    /// The daily look for a newer release, when it is due: a newer one is named on the
    /// home page and in About.
    fn started(&mut self, cx: &Context) {
        let Some(feed) = self.release_feed.clone() else {
            return;
        };
        let mut daily = updates::Daily::load();
        let now = std::time::SystemTime::now();
        if !daily.due(now) {
            return;
        }
        daily.tried(now);
        if let Err(error) = daily.save() {
            log::warn!("The time of the update check was not saved: {error:#}");
        }
        self.release = ReleaseStatus::Checking;
        let sender = cx.sender.clone();
        thread::spawn(move || {
            let result = updates::check(&feed);
            let version = result
                .as_ref()
                .ok()
                .and_then(Option::as_ref)
                .map(|release| release.version.to_string());
            sender.send(Update::Front(Box::new(move |front| {
                if result.is_ok() {
                    let mut daily = updates::Daily::load();
                    daily.checked(std::time::SystemTime::now());
                    if let Err(error) = daily.save() {
                        log::warn!("The time of the update check was not saved: {error:#}");
                    }
                }
                if let Some(front) = front.any().downcast_mut::<DesktopFront>() {
                    front.release = ReleaseStatus::Checked(result);
                }
            })));
            if let Some(version) = version {
                sender.send(Update::Notice(format!(
                    "Вышел Rustylight {version}. Скачать — «Настройки → О программе»."
                )));
            }
        });
    }

    fn pick_preset(&mut self, index: i32) {
        self.pick_stream_preset(index);
    }

    fn set_choice(&mut self, key: &str, index: i32) {
        let index = index.max(0) as usize;
        if !self.set_stream_choice(key, index) && !settings::set_choice(FIELDS, self, key, index) {
            unknown(key);
        }
    }

    fn set_flag(&mut self, key: &str, value: bool) {
        if key == "daily-update-check" {
            let mut daily = updates::Daily::load();
            daily.off = !value;
            if let Err(error) = daily.save() {
                log::warn!("The update check setting was not saved: {error:#}");
            }
            return;
        }
        if !self.set_stream_flag(key, value)
            && !self.draft.playback.rustyshine.set_flag(key, value)
            && !settings::set_flag(FIELDS, self, key, value)
        {
            unknown(key);
        }
    }

    fn set_level(&mut self, key: &str, value: f32) {
        if !self.set_stream_level(key, value) && !settings::set_level(FIELDS, self, key, value) {
            unknown(key);
        }
    }

    fn action(&mut self, key: &str, cx: &Context) -> Result<()> {
        match key {
            "open-reports" => open_reports(),
            "send-reports" => {
                if !matches!(self.reports, ReportsStatus::Sending) {
                    self.reports = ReportsStatus::Sending;
                    let sender = cx.sender.clone();
                    // A computer that does not answer takes the connection timeout.
                    thread::spawn(move || {
                        let said = reports::send_all();
                        sender.send(Update::Front(Box::new(move |front| {
                            if let Some(front) = front.any().downcast_mut::<DesktopFront>() {
                                front.reports = ReportsStatus::Done(said);
                            }
                        })));
                    });
                }
                Ok(())
            }
            "check-updates" => {
                if let Some(feed) = self.release_feed.clone()
                    && !matches!(self.release, ReleaseStatus::Checking)
                {
                    self.release = ReleaseStatus::Checking;
                    let sender = cx.sender.clone();
                    thread::spawn(move || {
                        let result = updates::check(&feed);
                        sender.send(Update::Front(Box::new(move |front| {
                            if let Some(front) = front.any().downcast_mut::<DesktopFront>() {
                                front.release = ReleaseStatus::Checked(result);
                            }
                        })));
                    });
                }
                Ok(())
            }
            "open-release" => match &self.release {
                ReleaseStatus::Checked(Ok(Some(release))) => updates::open_release(release),
                _ => Ok(()),
            },
            _ => Ok(()),
        }
    }

    fn language(&self) -> Language {
        self.draft.language
    }

    fn dirty(&self) -> bool {
        self.draft != self.saved
    }

    fn save(&mut self) -> Result<SaveJob> {
        let draft = self.draft;
        draft.playback.validate()?;
        self.pending = Some(draft);
        Ok(Box::new(move |client, prefs| {
            client.set_profile(draft.profile)?;
            client.set_record_metrics(draft.record_metrics);
            prefs.language = draft.language;
            let mut settings = Settings::load()?;
            settings.playback = draft.playback;
            settings.save()
        }))
    }

    fn load(&mut self, profile: Profile, record_metrics: bool, prefs: &Prefs) {
        let saving = self.pending.take();
        self.saved = Draft {
            profile,
            record_metrics,
            playback: saving.map_or(self.saved.playback, |draft| draft.playback),
            language: prefs.language,
        };
        // Changed after the save started: the newer edits stay, to be saved next time.
        if saving.is_none_or(|draft| draft == self.draft) {
            self.draft = self.saved;
        }
    }

    fn display(&mut self, size: (u32, u32), rate: Option<u32>) {
        self.native_size = Some(size);
        self.native_rate = rate;
        // The launcher tells the screen once its stored state is loaded, so this is the
        // profile nobody has chosen yet.
        if std::mem::take(&mut self.first_start) && self.draft.profile == Profile::default() {
            self.draft.profile = presets::first_start_profile(size, rate, self.caps.hevc());
            self.draft.playback.auto_bitrate = true;
        }
    }

    fn any(&mut self) -> &mut dyn Any {
        self
    }
}
