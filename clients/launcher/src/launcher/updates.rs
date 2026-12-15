//! What the worker reports back: every update lands here and changes what is shown.
use super::{Launcher, dirty};
use crate::Page;
use crate::backend::{Cover, Outcome, Update};
use slint::Image;
use std::time::Instant;

impl Launcher {
    pub fn receive(&mut self, update: Update) {
        match update {
            Update::Ready {
                saved,
                last,
                profile,
                record_metrics,
                prefs,
                notice,
            } => {
                self.ready = true;
                self.busy = None;
                self.saving = false;
                if std::mem::take(&mut self.unavailable) {
                    self.sheet = None;
                }
                self.front.load(profile, record_metrics, &prefs);
                self.prefs = prefs;
                self.hosts.saved = saved;
                self.hosts.last = last;
                if !std::mem::replace(&mut self.started, true) {
                    let cx = crate::Context {
                        language: self.language(),
                        hosts: &[],
                        sender: &self.sender,
                    };
                    self.front.started(&cx);
                }
                if let Some(notice) = notice {
                    self.notice = format!("{} {}", self.tr(notice.message), notice.detail)
                        .trim()
                        .to_owned();
                }
                self.normalize_focus();
                self.touch(dirty::ALL);
            }
            Update::Unavailable(error) => {
                let message = self.user_error(&error);
                self.busy = None;
                // A save sent before this is answered with this update, not with its own.
                self.saving = false;
                self.ready = false;
                self.unavailable = true;
                // Stays on the home page after the sheet is closed; any request reopens it.
                self.notice = message.clone();
                self.show_unavailable(message);
                self.touch(dirty::ALL);
            }
            Update::Completed {
                result,
                saved,
                last,
                prefs,
            } => {
                self.busy = None;
                self.hosts.saved = saved;
                self.hosts.last = last;
                self.prefs = prefs;
                self.polling.last_check = None;
                self.waking = None;
                let cancelled = std::mem::take(&mut self.pairing_cancelled);
                self.outcome(result, cancelled);
                self.normalize_focus();
                self.touch(dirty::ALL);
            }
            Update::Discovered(result) => {
                self.polling.scanning = false;
                self.polling.scan_shown = false;
                match result {
                    Ok(hosts) => self.hosts.discovered = hosts,
                    Err(error) => {
                        self.notice = format!(
                            "{} {}",
                            self.tr("Поиск в локальной сети недоступен."),
                            self.user_error(&error)
                        )
                    }
                }
                self.normalize_focus();
                self.touch(dirty::ROWS | dirty::FOCUS | dirty::STATUS);
            }
            Update::Statuses(result) => {
                self.polling.checking = false;
                self.polling.last_check = Some(Instant::now());
                match result {
                    Ok(statuses) => {
                        self.hosts.statuses = statuses;
                        self.request_catalogs();
                    }
                    Err(error) => self.notice = self.user_error(&error),
                }
                self.normalize_focus();
                self.touch(dirty::ROWS | dirty::FOCUS | dirty::STATUS | dirty::SETTINGS);
            }
            Update::SettingsSaved {
                result,
                profile,
                record_metrics,
                prefs,
            } => {
                // `busy` belongs to the request the user is waiting for; a save runs beside it.
                self.saving = false;
                let language = self.language();
                match result {
                    Ok(()) => {
                        self.front.load(profile, record_metrics, &prefs);
                        self.prefs = prefs;
                        self.notice.clear();
                        // What the user changed while this save ran.
                        self.autosave();
                    }
                    // The draft is kept and saved again with the next change. Not at once: a
                    // save that keeps failing would repeat without end.
                    Err(error) => self.notice = self.user_error(&error),
                }
                // Tiles and the hero show the profile. A save follows every change, so it
                // redraws no more than it can change.
                self.touch(if self.language() == language {
                    dirty::ROWS | dirty::SETTINGS | dirty::STATUS
                } else {
                    dirty::ALL
                });
            }
            Update::Catalog(address, result) => {
                let language = self.language();
                let entry = self.hosts.catalogs.entry(address.clone()).or_default();
                entry.loading = false;
                entry.fetched = Some(Instant::now());
                match result {
                    Ok((info, apps)) => {
                        entry.update(info, apps);
                        self.autostart(&address);
                    }
                    Err(error) => {
                        entry.error = Some(language.message(&rustylight_app::user_error(&error)))
                    }
                }
                self.normalize_focus();
                self.touch(dirty::ROWS | dirty::FOCUS | dirty::SETTINGS);
            }
            Update::Cover(address, host, app, generation, buffer) => {
                self.cover(&address, &host, app, generation, buffer);
            }
            Update::Front(work) => {
                work(self.front.as_mut());
                self.touch(dirty::SETTINGS | dirty::STATUS);
            }
            Update::Notice(message) => {
                // What the user is reading stays: an error, or the progress of a request.
                if self.notice.is_empty() && self.busy.is_none() {
                    self.notice = self.language().message(&message);
                    self.touch(dirty::STATUS);
                }
            }
        }
    }

    /// What a finished request changes: a pairing to start, a catalog to show, or its error.
    /// A pairing the user left (`cancelled`) ends without one.
    fn outcome(&mut self, result: anyhow::Result<Outcome>, cancelled: bool) {
        match result {
            Err(_) if cancelled => {}
            Ok(Outcome::Pair(info)) => self.start_pairing(info),
            Ok(Outcome::Library(info, apps)) => {
                let address = info.address.clone();
                self.store_catalog(&address, info.clone(), apps);
                self.store_status(info);
                if self.page == Page::Pair {
                    self.pairing = None;
                    self.page = Page::Home;
                    self.wants_focus = true;
                }
                if self.page == Page::Home && self.sheet.is_none() {
                    self.focus_host(&address);
                }
            }
            Ok(Outcome::Hosts) => {
                if self.page == Page::Pair {
                    self.pairing = None;
                    self.page = Page::Home;
                    self.wants_focus = true;
                }
            }
            Ok(Outcome::Exit) => self.close = true,
            Err(error) => {
                let message = self.user_error(&error);
                match &mut self.pairing {
                    Some(pairing) if self.page == Page::Pair && pairing.waiting => {
                        pairing.waiting = false;
                        pairing.error = message;
                    }
                    _ => self.failure(message),
                }
            }
        }
    }

    /// A cover that was loaded for an app this computer still lists, unless a newer one is
    /// shown already.
    fn cover(&mut self, address: &str, host: &str, app: i32, generation: Instant, buffer: Cover) {
        if let Some(entry) = self.hosts.catalogs.get_mut(address)
            && entry.info.as_ref().is_some_and(|info| info.id == host)
            && entry.apps.iter().any(|known| known.id == app)
            && entry
                .covers
                .get(&app)
                .is_none_or(|(previous, _)| *previous <= generation)
        {
            entry
                .covers
                .insert(app, (generation, Image::from_rgba8(buffer)));
            self.touch(dirty::ROWS);
        }
    }

    /// The player that ran on its own has ended: host states change (the app may still run), so
    /// they are checked now, and a failure is shown like any other.
    pub fn session_ended(&mut self, error: Option<String>) {
        self.polling.last_check = None;
        for catalog in self.hosts.catalogs.values_mut() {
            catalog.fetched = None;
        }
        if let Some(message) = error {
            self.failure(message);
        }
        self.touch(dirty::ALL);
    }
}
