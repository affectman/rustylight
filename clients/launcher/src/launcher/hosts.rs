//! The computers the launcher knows: their status, catalogs and names.
use super::{Launcher, ROW_HERO, wall::TileAction};
use crate::Page;
use crate::backend::Action;
use rustylight_app::{App, HostStatus, Info, Profile};
use slint::Image;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

pub(super) const CATALOG_STALE: Duration = Duration::from_secs(90);

#[derive(Default)]
pub(super) struct Catalog {
    pub(super) info: Option<Info>,
    pub(super) apps: Vec<App>,
    pub(super) covers: BTreeMap<i32, (Instant, Image)>,
    pub(super) loading: bool,
    pub(super) error: Option<String>,
    pub(super) fetched: Option<Instant>,
}

impl Catalog {
    pub(super) fn cover(&self, app: i32) -> Option<&Image> {
        self.covers.get(&app).map(|(_, image)| image)
    }

    pub(super) fn update(&mut self, info: Info, apps: Vec<App>) {
        if self.info.as_ref().is_some_and(|old| old.id != info.id) {
            self.covers.clear();
        }
        self.covers
            .retain(|id, _| apps.iter().any(|app| app.id == *id));
        self.info = Some(info);
        self.apps = apps;
        self.error = None;
        self.loading = false;
        self.fetched = Some(Instant::now());
    }
}

/// The computers the launcher knows and what it has learnt about them.
#[derive(Default)]
pub(crate) struct Hosts {
    /// Paired or remembered: name and address.
    pub(crate) saved: Vec<(String, String)>,
    /// Found in the local network: name and address.
    pub(crate) discovered: Vec<(String, String)>,
    pub(super) statuses: Vec<HostStatus>,
    /// By address.
    pub(super) catalogs: BTreeMap<String, Catalog>,
    /// Addresses whose hidden apps are shown for now.
    pub(super) show_hidden: BTreeSet<String>,
    /// Hosts already seen since the launcher started: their autostart app runs only when a host
    /// first shows up, not after a refresh, a retry or the end of a stream.
    pub(super) autostart_seen: BTreeSet<String>,
    /// The last session: address, app and its profile.
    pub(crate) last: Option<(String, i32, Profile)>,
}

impl Launcher {
    pub(super) fn store_catalog(&mut self, address: &str, info: Info, apps: Vec<App>) {
        // A host the user opened is no longer a candidate for autostart.
        self.hosts.autostart_seen.insert(info.id.clone());
        self.hosts
            .catalogs
            .entry(address.to_owned())
            .or_default()
            .update(info, apps);
    }

    /// The first catalog of a host since the launcher started: run its autostart app, unless the
    /// user is busy with something else, the host runs another app, or the app runs on another
    /// device (that is never taken over without asking).
    pub(super) fn autostart(&mut self, address: &str) {
        let Some(catalog) = self.hosts.catalogs.get(address) else {
            return;
        };
        let Some(info) = catalog.info.as_ref().filter(|info| info.paired) else {
            return;
        };
        if !self.hosts.autostart_seen.insert(info.id.clone()) {
            return;
        }
        let Some(app) = self.prefs.autostart(&info.id) else {
            return;
        };
        let runs_elsewhere = info.busy && info.current_game != app;
        if self.busy.is_some()
            || self.sheet.is_some()
            || self.page != Page::Home
            || !catalog.apps.iter().any(|entry| entry.id == app)
            || runs_elsewhere
            || info.session_elsewhere
        {
            return;
        }
        let resume = info.busy;
        self.send(Action::Play(address.to_owned(), app, resume));
    }

    pub(super) fn store_status(&mut self, info: Info) {
        let status = HostStatus {
            name: info.name.clone(),
            address: info.address.clone(),
            info: Some(info),
            error: None,
        };
        if let Some(known) = self
            .hosts
            .statuses
            .iter_mut()
            .find(|s| s.address == status.address)
        {
            *known = status;
        } else {
            self.hosts.statuses.push(status);
        }
    }

    pub(super) fn request_catalogs(&mut self) {
        let now = Instant::now();
        let wanted: Vec<_> = self
            .hosts
            .statuses
            .iter()
            .filter_map(|status| status.info.as_ref())
            .filter(|info| info.paired)
            .filter(|info| {
                self.hosts
                    .catalogs
                    .get(&info.address)
                    .is_none_or(|catalog| {
                        !catalog.loading
                            && catalog.fetched.is_none_or(|at| now - at >= CATALOG_STALE)
                    })
            })
            .map(|info| info.address.clone())
            .collect();
        for address in wanted {
            let catalog = self.hosts.catalogs.entry(address.clone()).or_default();
            catalog.loading = true;
            let shown = catalog.covers.keys().copied().collect();
            self.send(Action::Catalog(address, shown));
        }
    }

    pub(super) fn recent_address(&self) -> Option<String> {
        if let Some((
            _,
            TileAction::Play { address, .. }
            | TileAction::Pair(address)
            | TileAction::Wake(address)
            | TileAction::Manage(address)
            | TileAction::Connect(address)
            | TileAction::Retry(address),
        )) = self.focused_tile()
        {
            return Some(address);
        }
        if self.wall.focus.0 == ROW_HERO {
            return self
                .hosts
                .last
                .as_ref()
                .map(|(address, _, _)| address.clone());
        }
        None
    }

    pub fn hosts(&self) -> Vec<(String, String)> {
        let mut hosts = self.hosts.saved.clone();
        for host in &self.hosts.discovered {
            if !hosts.iter().any(|(_, address)| address == &host.1) {
                hosts.push(host.clone());
            }
        }
        hosts
    }

    pub(super) fn status(&self, address: &str) -> Option<&HostStatus> {
        self.hosts
            .statuses
            .iter()
            .find(|status| status.address == address)
    }

    pub(super) fn info(&self, address: &str) -> Option<&Info> {
        self.status(address)
            .and_then(|status| status.info.as_ref())
            .or_else(|| {
                self.hosts
                    .catalogs
                    .get(address)
                    .and_then(|c| c.info.as_ref())
            })
    }

    pub(super) fn app_title(&self, address: &str, app: i32) -> Option<String> {
        self.hosts
            .catalogs
            .get(address)?
            .apps
            .iter()
            .find(|entry| entry.id == app)
            .map(|entry| entry.title.clone())
    }

    pub(super) fn host_name(&self, address: &str) -> String {
        self.info(address)
            .map(|info| info.name.clone())
            .or_else(|| {
                self.hosts()
                    .into_iter()
                    .find(|(_, known)| known == address)
                    .map(|(name, _)| name)
            })
            .unwrap_or_else(|| address.to_owned())
    }

    pub(crate) fn paired_infos(&self) -> Vec<Info> {
        self.hosts
            .statuses
            .iter()
            .filter_map(|status| status.info.clone())
            .filter(|info| info.paired)
            .collect()
    }
}
