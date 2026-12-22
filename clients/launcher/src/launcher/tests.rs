use super::{Command, Launcher, Presence, ROW_HERO, ROW_HOSTS, ROW_NAV, dirty, wall::TileAction};
use crate::backend::{Action, Outcome, Sender, Update};
use crate::locale::Language;
use crate::{Context, Front, HostState, Page, PairView, Prefs, SettingSection, StreamView};
use rustylight_app::{App, HostStatus, Info, Profile};
use slint::{Model, SharedString};
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Front whose draft is a count of changes: enough to drive the shared launcher in tests.
#[derive(Default)]
pub struct StubFront {
    pub language: Language,
    /// Changes made to the draft, and how many of them are stored.
    edits: u32,
    stored: u32,
    /// The draft a running save stores.
    pending: Option<u32>,
    pub loaded: Option<(Profile, bool)>,
    pub sections: Vec<SettingSection>,
    /// A fixed tile subtitle in the format of a real front, for pictures of the launcher.
    pub subtitle: Option<String>,
    /// A stream the launcher started runs in a window of its own.
    pub background: bool,
}

impl Front for StubFront {
    fn subtitle(&self, info: Option<&Info>, _: Language, preset: Option<i32>) -> String {
        if let Some(subtitle) = &self.subtitle {
            return subtitle.clone();
        }
        let name = info.map_or("?", |info| info.name.as_str());
        match preset {
            Some(preset) => format!("preset {preset} for {name}"),
            None => format!("profile for {name}"),
        }
    }
    fn presets(&self, _: Language) -> Vec<String> {
        vec!["Work".into(), "Game".into()]
    }
    fn stream(&self, _: &Context) -> StreamView {
        StreamView::default()
    }
    fn sections(&self, _: &Context) -> Vec<SettingSection> {
        self.sections.clone()
    }
    fn pick_preset(&mut self, _: i32) {}
    fn set_choice(&mut self, key: &str, index: i32) {
        if key == "language" {
            self.language = Language::from_index(index as usize);
        }
        self.edits += 1;
    }
    fn set_flag(&mut self, _: &str, _: bool) {
        self.edits += 1;
    }
    fn set_level(&mut self, _: &str, _: f32) {}
    fn action(&mut self, _: &str, _: &Context) -> anyhow::Result<()> {
        Ok(())
    }
    fn language(&self) -> Language {
        self.language
    }
    fn dirty(&self) -> bool {
        self.edits != self.stored
    }
    fn save(&mut self) -> anyhow::Result<crate::SaveJob> {
        self.pending = Some(self.edits);
        Ok(Box::new(|_, _| Ok(())))
    }
    fn load(&mut self, profile: Profile, record_metrics: bool, _: &Prefs) {
        // As the platform fronts do: what changed after the save started stays in the draft.
        self.stored = self.pending.take().unwrap_or(self.edits);
        self.loaded = Some((profile, record_metrics));
    }
    fn any(&mut self) -> &mut dyn std::any::Any {
        self
    }
    fn in_background(&self) -> bool {
        self.background
    }
}

pub fn launcher() -> (Launcher, mpsc::Receiver<Action>) {
    let (tx, requests) = mpsc::channel();
    let (updates, _) = mpsc::channel();
    let sender = Sender::new(updates, std::sync::Arc::new(|| {}));
    let mut launcher = Launcher::new(tx, sender, Box::new(StubFront::default()));
    launcher.ready = true;
    (launcher, requests)
}

fn completed(result: anyhow::Result<Outcome>) -> Update {
    Update::Completed {
        result,
        saved: vec![],
        last: None,
        prefs: Prefs::default(),
    }
}

pub fn info(address: &str, paired: bool) -> Info {
    Info {
        address: address.into(),
        name: "Gaming PC".into(),
        id: format!("id-{address}"),
        hevc: true,
        busy: false,
        paired,
        current_game: 0,
        sunshine: false,
        utf8_text: false,
        codec_modes: 0x101,
        max_audio_channels: 2,
        mac: None,
        extensions: 0,
        session_elsewhere: false,
        panel: None,
    }
}

fn app(id: i32, title: &str) -> App {
    App {
        id,
        title: title.into(),
    }
}

fn online(launcher: &mut Launcher, info: Info, apps: Vec<App>) {
    let address = info.address.clone();
    launcher
        .hosts
        .saved
        .push((info.name.clone(), address.clone()));
    launcher.receive(Update::Statuses(Ok(vec![HostStatus {
        name: info.name.clone(),
        address: address.clone(),
        info: Some(info.clone()),
        error: None,
    }])));
    launcher.receive(Update::Catalog(address, Ok((info, apps))));
}

fn drain(requests: &mpsc::Receiver<Action>) {
    while requests.try_recv().is_ok() {}
}

#[test]
fn stale_cover_cannot_replace_a_newer_cover_or_cross_host_identity() {
    let (mut launcher, _) = launcher();
    let address = "192.0.2.1:47989";
    let info = info(address, true);
    let host = info.id.clone();
    launcher.store_catalog(address, info.clone(), vec![app(1, "Desktop")]);
    let now = Instant::now();
    let cover = || slint::SharedPixelBuffer::new(1, 1);
    launcher.receive(Update::Cover(address.into(), host.clone(), 1, now, cover()));
    launcher.receive(Update::Cover(
        address.into(),
        host.clone(),
        1,
        now - Duration::from_secs(1),
        cover(),
    ));
    assert_eq!(launcher.hosts.catalogs[address].covers[&1].0, now);
    launcher.store_catalog(
        address,
        Info {
            id: "replacement".into(),
            ..info
        },
        vec![app(1, "Desktop")],
    );
    launcher.receive(Update::Cover(address.into(), host, 1, now, cover()));
    assert!(launcher.hosts.catalogs[address].cover(1).is_none());
}

#[test]
fn only_a_scan_the_user_waits_for_is_shown_on_the_wall() {
    let (mut launcher, _requests) = launcher();
    let searching = |launcher: &Launcher| launcher.rows().last().unwrap().header.loading;
    let start = Instant::now();
    // The periodic scan: it runs, and the wall stays as it was, without a spinner to draw.
    launcher.dirty = 0;
    launcher.tick(start, Presence::Front);
    assert!(launcher.polling.scanning && launcher.polling.wants_scan);
    assert!(!searching(&launcher));
    assert_eq!(launcher.dirty, 0, "nothing to redraw");
    // The user asks while it runs: the same scan is shown from here on.
    launcher.polling.wants_scan = false;
    launcher.command(Command::Refresh);
    assert!(searching(&launcher) && !launcher.polling.wants_scan);
    launcher.receive(Update::Discovered(Ok(vec![])));
    assert!(!searching(&launcher) && !launcher.polling.scanning);
    // The next periodic one is silent again, and one the user starts is shown at once.
    launcher.tick(Instant::now() + super::SCAN_EVERY, Presence::Front);
    assert!(launcher.polling.scanning && !searching(&launcher));
    launcher.receive(Update::Discovered(Ok(vec![])));
    launcher.command(Command::Refresh);
    assert!(launcher.polling.scanning && searching(&launcher));
}

#[test]
fn nothing_periodic_runs_while_the_launcher_is_in_the_background() {
    let (mut launcher, requests) = launcher();
    let address = "192.0.2.7:47989".to_owned();
    launcher.hosts.saved = vec![("Gaming PC".into(), address)];
    let start = Instant::now();
    let background = |launcher: &mut Launcher, value: bool| {
        launcher
            .front
            .any()
            .downcast_mut::<StubFront>()
            .unwrap()
            .background = value;
    };
    // A stream runs in its own window, or the launcher's window is minimized.
    for (stream, presence) in [(true, Presence::Front), (false, Presence::Hidden)] {
        background(&mut launcher, stream);
        launcher.tick(start, presence);
        assert!(!launcher.polling.scanning && !launcher.polling.checking);
        assert!(requests.try_recv().is_err());
    }
    // Back in front: the scan is due, and the statuses on the wall are checked at once.
    background(&mut launcher, false);
    launcher.polling.last_check = Some(start);
    launcher.tick(start + Duration::from_secs(1), Presence::Front);
    assert!(launcher.polling.scanning && launcher.polling.checking);
    assert!(matches!(requests.try_recv(), Ok(Action::RefreshStatuses)));
}

#[test]
fn behind_another_window_the_launcher_scans_and_checks_five_times_less_often() {
    let (mut launcher, requests) = launcher();
    launcher.hosts.saved = vec![("Gaming PC".into(), "192.0.2.7:47989".to_owned())];
    let checked = |launcher: &mut Launcher, requests: &mpsc::Receiver<Action>| {
        let asked = matches!(requests.try_recv(), Ok(Action::RefreshStatuses));
        launcher.polling.checking = false;
        launcher.polling.scanning = false;
        asked
    };
    let start = Instant::now();
    launcher.tick(start, Presence::Front);
    assert!(checked(&mut launcher, &requests));
    let last = launcher.polling.last_check.unwrap();
    // The usual six seconds later, with another window in front: not yet.
    launcher.tick(last + super::STATUS_EVERY, Presence::Behind);
    assert!(!checked(&mut launcher, &requests));
    launcher.tick(last + super::STATUS_EVERY * 5, Presence::Behind);
    assert!(checked(&mut launcher, &requests));
    // The focus comes back: the wall is brought up to date at once.
    let last = launcher.polling.last_check.unwrap();
    launcher.tick(last + Duration::from_secs(1), Presence::Front);
    assert!(checked(&mut launcher, &requests));
}

#[test]
fn manual_address_is_entered_while_discovery_runs() {
    let (mut launcher, requests) = launcher();
    launcher.polling.scanning = true;
    launcher.normalize_focus();
    // Without hosts the hero offers manual entry as its only action.
    assert_eq!(launcher.wall.focus, (ROW_HERO, 0));
    launcher.command(Command::Accept);
    assert!(launcher.sheet_view().input_visible);
    launcher.sheet_action(0, "  ");
    assert!(
        launcher.sheet_open(),
        "an empty address keeps the sheet open"
    );
    launcher.sheet_action(0, "10.8.0.2");
    assert!(matches!(requests.try_recv(), Ok(Action::Open(address)) if address == "10.8.0.2"));
    assert!(launcher.is_busy());
}

#[test]
fn player_error_opens_failure_sheet() {
    let (mut launcher, _) = launcher();
    launcher.receive(completed(Err(anyhow::anyhow!(
        "MediaCodec configure failed"
    ))));
    let sheet = launcher.sheet_view();
    assert!(sheet.visible);
    assert_eq!(sheet.title, "Не получилось");
    assert_eq!(sheet.body, "MediaCodec configure failed");
}

#[test]
fn controller_walks_from_the_hero_to_the_add_row_and_rescans() {
    let (mut launcher, _requests) = launcher();
    launcher.normalize_focus();
    launcher.command(Command::Down);
    assert_eq!(launcher.wall.focus, (ROW_HOSTS, 0));
    launcher.command(Command::Right);
    launcher.command(Command::Right);
    assert_eq!(
        launcher.wall.focus,
        (ROW_HOSTS, 1),
        "focus stays on the last tile"
    );
    launcher.command(Command::Accept);
    assert!(launcher.polling.scanning && launcher.polling.wants_scan);
    launcher.command(Command::Up);
    launcher.command(Command::Up);
    assert_eq!(launcher.wall.focus.0, ROW_NAV);
    launcher.command(Command::Right);
    launcher.command(Command::Accept);
    assert_eq!(launcher.page, Page::Profiles);
}

#[test]
fn autostart_runs_once_when_the_host_first_shows_up() {
    let (mut launcher, requests) = launcher();
    let address = "192.0.2.7:47989".to_owned();
    let info = info(&address, true);
    launcher.prefs.set_autostart(&info.id, Some(1));
    let apps = vec![App {
        id: 1,
        title: "Desktop".into(),
    }];
    launcher.receive(Update::Catalog(
        address.clone(),
        Ok((info.clone(), apps.clone())),
    ));
    assert!(matches!(
        requests.try_recv(),
        Ok(Action::Play(started, 1, false)) if started == address
    ));
    // The stream ended and the catalog refreshes: nothing starts again.
    launcher.receive(completed(Ok(Outcome::Hosts)));
    launcher.receive(Update::Catalog(address.clone(), Ok((info, apps))));
    assert!(requests.try_recv().is_err());
}

#[test]
fn autostart_never_takes_over_or_replaces_a_running_app() {
    for (current_game, elsewhere) in [(2, false), (1, true)] {
        let (mut launcher, requests) = launcher();
        let address = "192.0.2.8:47989".to_owned();
        let mut info = info(&address, true);
        info.busy = true;
        info.current_game = current_game;
        info.session_elsewhere = elsewhere;
        launcher.prefs.set_autostart(&info.id, Some(1));
        let apps = vec![
            App {
                id: 1,
                title: "Desktop".into(),
            },
            App {
                id: 2,
                title: "Game".into(),
            },
        ];
        launcher.receive(Update::Catalog(address, Ok((info, apps))));
        assert!(requests.try_recv().is_err(), "{current_game} {elsewhere}");
    }
}

#[test]
fn leaving_the_pin_page_cancels_pairing_without_an_error_sheet() {
    let (mut launcher, requests) = launcher();
    launcher.receive(completed(Ok(Outcome::Pair(info("127.0.0.1:47989", false)))));
    let Ok(Action::Pair { cancelled, .. }) = requests.try_recv() else {
        panic!("pairing was not requested");
    };
    assert!(!cancelled.load(Ordering::Acquire));
    launcher.back();
    assert!(
        cancelled.load(Ordering::Acquire),
        "the worker is told to stop"
    );
    // The worker's answer to the cancelled request is not an error for the user.
    launcher.receive(completed(Err(anyhow::anyhow!("host request cancelled"))));
    assert!(launcher.sheet.is_none());
    assert!(!launcher.is_busy());
    // A later failure is shown again.
    launcher.receive(completed(Err(anyhow::anyhow!("offline"))));
    assert!(launcher.sheet.is_some());
}

#[test]
fn back_closes_the_sheet_then_leaves_pages_but_not_a_running_request() {
    let (mut launcher, requests) = launcher();
    launcher.receive(completed(Ok(Outcome::Pair(info("127.0.0.1:47989", false)))));
    assert_eq!(launcher.page, Page::Pair);
    assert!(matches!(requests.try_recv(), Ok(Action::Pair { pin, .. }) if pin.len() == 4));
    launcher.go(Page::Settings);
    assert_eq!(
        launcher.page,
        Page::Settings,
        "the top bar leaves the PIN page"
    );
    assert_eq!(launcher.pair_view(), PairView::default());
    launcher.back();
    assert_eq!(launcher.page, Page::Home);
    launcher.receive(completed(Ok(Outcome::Pair(info("127.0.0.1:47989", false)))));
    launcher.back();
    assert_eq!(
        launcher.page,
        Page::Home,
        "Back cancels pairing even while it waits"
    );
    launcher.go(Page::Settings);
    launcher.back();
    assert_eq!(launcher.page, Page::Home);
    assert!(
        launcher.is_busy(),
        "leaving a page does not cancel the request"
    );
}

#[test]
fn discovery_keeps_the_pairing_page_and_its_error() {
    let (mut launcher, _requests) = launcher();
    launcher.receive(completed(Ok(Outcome::Pair(info("10.8.0.2:47989", false)))));
    launcher.receive(completed(Err(anyhow::anyhow!("Pairing failed"))));
    launcher.receive(Update::Discovered(Ok(vec![(
        "Other PC".into(),
        "192.168.1.2:47989".into(),
    )])));
    assert_eq!(launcher.page, Page::Pair);
    assert_eq!(launcher.pair_view().error, "Pairing failed");
    assert!(!launcher.pair_view().waiting);
    assert_eq!(launcher.hosts.discovered.len(), 1);
}

#[test]
fn known_hosts_survive_an_empty_multicast_response() {
    let (mut launcher, _requests) = launcher();
    launcher
        .hosts
        .saved
        .push(("VPN host".into(), "10.8.0.2:47989".into()));
    launcher.receive(Update::Discovered(Ok(vec![])));
    assert_eq!(launcher.hosts(), launcher.hosts.saved);
    assert!(
        launcher
            .rows()
            .iter()
            .any(|row| row.key == "10.8.0.2:47989")
    );
}

#[test]
fn last_session_is_offered_again_and_starts_without_resume() {
    let (mut launcher, requests) = launcher();
    launcher
        .hosts
        .saved
        .push(("PC".into(), "10.8.0.2:47989".into()));
    launcher.hosts.last = Some(("10.8.0.2:47989".into(), 3, Profile::gaming()));
    launcher.normalize_focus();
    assert_eq!(launcher.wall.focus, (ROW_HERO, 0));
    assert_eq!(
        launcher.hero().subtitle,
        "profile for ?",
        "before the first probe nothing is known about the host"
    );
    launcher.command(Command::Accept);
    assert!(
        matches!(requests.try_recv(), Ok(Action::Play(address, 3, false)) if address == "10.8.0.2:47989")
    );
}

fn settings_saved(result: anyhow::Result<()>) -> Update {
    Update::SettingsSaved {
        result,
        profile: Profile::gaming(),
        record_metrics: true,
        prefs: Prefs::default(),
    }
}

fn save_requests(requests: &mpsc::Receiver<Action>) -> usize {
    requests
        .try_iter()
        .filter(|action| matches!(action, Action::SaveSettings(_)))
        .count()
}

#[test]
fn a_changed_setting_is_saved_at_once_and_a_failed_save_keeps_the_draft() {
    let (mut launcher, requests) = launcher();
    launcher.ready = false;
    launcher.edit_settings(|front| front.set_flag("record-metrics", false));
    assert_eq!(
        save_requests(&requests),
        0,
        "nothing is stored before the stored state is read"
    );
    launcher.receive(Update::Ready {
        saved: vec![],
        last: None,
        profile: Profile::gaming(),
        record_metrics: true,
        prefs: Prefs::default(),
        notice: None,
    });
    assert!(!launcher.is_dirty());
    launcher.edit_settings(|front| front.set_flag("record-metrics", false));
    assert_eq!(save_requests(&requests), 1, "there is no Save button");
    assert!(launcher.is_saving());
    assert!(!launcher.is_busy(), "a save does not block the launcher");
    launcher.receive(settings_saved(Err(anyhow::anyhow!(
        "Keychain write failed"
    ))));
    assert!(!launcher.is_saving());
    assert!(launcher.is_dirty(), "the unsaved draft is kept");
    assert!(launcher.notice.contains("Keychain write failed"));
    assert_eq!(
        save_requests(&requests),
        0,
        "a failed save is not repeated on its own"
    );
    launcher.edit_settings(|front| front.set_flag("record-metrics", true));
    assert_eq!(save_requests(&requests), 1, "the next change saves again");
    launcher.receive(settings_saved(Ok(())));
    assert!(!launcher.is_dirty());
    assert!(launcher.notice.is_empty());
    assert_eq!(save_requests(&requests), 0);
}

#[test]
fn changes_made_while_saving_are_saved_when_the_save_returns() {
    let (mut launcher, requests) = launcher();
    launcher.edit_settings(|front| front.set_flag("record-metrics", false));
    // A slider being dragged: many changes while the first save is still running.
    for _ in 0..5 {
        launcher.edit_settings(|front| front.set_flag("record-metrics", true));
    }
    assert_eq!(save_requests(&requests), 1, "one save at a time");
    // The first change is stored; the draft is ahead of it, so it is saved in turn.
    launcher.receive(settings_saved(Ok(())));
    assert!(launcher.is_dirty());
    assert_eq!(save_requests(&requests), 1, "the later changes in one save");
    assert!(launcher.is_saving());
    launcher.take_dirty();
    launcher.receive(settings_saved(Ok(())));
    assert!(!launcher.is_dirty());
    assert!(!launcher.is_saving());
    assert_eq!(save_requests(&requests), 0);
    assert_eq!(
        launcher.take_dirty(),
        dirty::ROWS | dirty::SETTINGS | dirty::STATUS,
        "a save redraws the profile lines, not the whole window"
    );
}

#[test]
fn a_save_beside_another_request_leaves_that_request_running() {
    let (mut launcher, requests) = launcher();
    launcher.normalize_focus();
    launcher.command(Command::Accept);
    launcher.sheet_action(0, "10.0.0.2");
    assert!(matches!(requests.try_recv(), Ok(Action::Open(_))));
    assert!(launcher.is_busy(), "the computer is being opened");
    launcher.edit_settings(|front| front.set_flag("record-metrics", false));
    assert_eq!(save_requests(&requests), 1);
    launcher.receive(settings_saved(Ok(())));
    assert!(
        launcher.is_busy(),
        "the save finished, the open has not yet"
    );
}

#[test]
fn unavailable_state_offers_retry_and_a_confirmed_profile_reset() {
    let (mut launcher, requests) = launcher();
    launcher.ready = false;
    launcher.receive(Update::Unavailable(anyhow::anyhow!(
        "profile cannot be decrypted"
    )));
    assert!(launcher.sheet_open());
    let sheet = launcher.sheet_view();
    assert!(sheet.body.contains("profile cannot be decrypted"));
    assert_eq!(
        sheet.actions.row_count(),
        4,
        "retry, settings, profile, close"
    );
    launcher.sheet_action(0, "");
    assert!(matches!(requests.try_recv(), Ok(Action::RetryStart)));
    launcher.receive(Update::Unavailable(anyhow::anyhow!("still broken")));
    launcher.sheet_action(2, "");
    assert!(launcher.sheet_open(), "a profile reset is confirmed first");
    assert!(requests.try_recv().is_err());
    launcher.sheet_action(0, "");
    assert!(matches!(requests.try_recv(), Ok(Action::ResetProfile)));
    launcher.receive(Update::Ready {
        saved: vec![],
        last: None,
        profile: Profile::default(),
        record_metrics: false,
        prefs: Prefs::default(),
        notice: Some(crate::Notice {
            message: "Профиль не прочитан и начат заново. Копия старого профиля:",
            detail: "C:/copy".into(),
        }),
    });
    assert!(launcher.ready);
    assert!(!launcher.sheet_open());
    assert!(launcher.notice.ends_with("C:/copy"));
}

#[test]
fn an_app_can_keep_its_own_preset() {
    let (mut launcher, requests) = launcher();
    let host = info("192.168.1.120:47989", true);
    let id = host.id.clone();
    online(&mut launcher, host, vec![app(1, "Desktop"), app(2, "Game")]);
    drain(&requests);
    launcher.wall.focus = (ROW_HOSTS, 1);
    launcher.command(Command::Menu);
    assert!(
        launcher
            .sheet_view()
            .actions
            .row_data(0)
            .unwrap()
            .contains("Профиль"),
        "the preset is the first entry of the app menu"
    );
    launcher.sheet_action(0, "");
    assert_eq!(
        launcher.sheet_view().actions.row_count(),
        4,
        "general, two presets, cancel"
    );
    launcher.sheet_action(2, "");
    assert!(matches!(
        requests.try_recv(),
        Ok(Action::SetAppPreset(_, host, 2, Some(1))) if host == id
    ));
    let mut prefs = Prefs::default();
    prefs.set_app_preset(&id, 2, Some(1));
    launcher.receive(Update::Completed {
        result: Ok(Outcome::Hosts),
        saved: launcher.hosts.saved.clone(),
        last: None,
        prefs,
    });
    let tiles = &launcher.rows()[0].tiles;
    assert_eq!(tiles[0].1.subtitle, "profile for Gaming PC");
    assert_eq!(tiles[1].1.subtitle, "preset 1 for Gaming PC");
}

#[test]
fn back_on_the_first_home_row_is_left_to_the_platform() {
    let (mut launcher, _) = launcher();
    launcher.normalize_focus();
    assert!(
        !launcher.back(),
        "Android closes the app on an unhandled Back"
    );
    launcher.command(Command::Down);
    assert!(launcher.back(), "Back first returns focus to the first row");
}

#[test]
fn language_change_redraws_everything() {
    let (mut launcher, _) = launcher();
    launcher.take_dirty();
    launcher.edit_settings(|front| front.set_choice("language", 1));
    assert_eq!(launcher.language(), Language::from_code("en").unwrap());
    assert_eq!(launcher.take_dirty(), dirty::ALL);
    assert_eq!(launcher.rows().last().unwrap().header.name, "ADD COMPUTER");
}

#[test]
fn running_session_leads_and_another_app_asks_before_switching() {
    let (mut launcher, requests) = launcher();
    let mut host = info("192.168.1.120:47989", true);
    host.busy = true;
    host.current_game = 7;
    online(
        &mut launcher,
        host,
        vec![app(1, "Desktop"), app(7, "Night Track")],
    );
    drain(&requests);
    let hero = launcher.hero();
    assert!(hero.visible && hero.running);
    assert_eq!(hero.title, "NIGHT TRACK");
    launcher.normalize_focus();
    launcher.command(Command::Accept);
    assert!(matches!(requests.try_recv(), Ok(Action::Play(_, 7, true))));
    launcher.busy = None;
    launcher.command(Command::Down);
    assert_eq!(launcher.wall.focus, (ROW_HOSTS, 0));
    launcher.command(Command::Accept);
    assert!(launcher.sheet_open(), "switching apps needs confirmation");
    assert!(requests.try_recv().is_err());
    launcher.sheet_action(0, "");
    assert!(matches!(requests.try_recv(), Ok(Action::Switch(_, 7, 1))));
}

#[test]
fn hidden_apps_leave_the_row_until_shown_from_the_host_menu() {
    let (mut launcher, requests) = launcher();
    let host = info("192.168.1.120:47989", true);
    let id = host.id.clone();
    online(
        &mut launcher,
        host,
        vec![app(1, "Desktop"), app(2, "Steam")],
    );
    drain(&requests);
    launcher.prefs.set_hidden(&id, 2, true);
    let titles = |launcher: &Launcher| -> Vec<String> {
        launcher.rows()[0]
            .tiles
            .iter()
            .filter(|(action, _)| matches!(action, TileAction::Play { .. }))
            .map(|(_, tile)| tile.title.to_string())
            .collect()
    };
    assert_eq!(titles(&launcher), ["Desktop"]);
    launcher
        .hosts
        .show_hidden
        .insert("192.168.1.120:47989".into());
    assert_eq!(titles(&launcher), ["Desktop", "Steam"]);
}

#[test]
fn unreachable_saved_host_offers_wake_and_retry() {
    let (mut launcher, _requests) = launcher();
    launcher
        .hosts
        .saved
        .push(("Laptop".into(), "10.8.0.2:47989".into()));
    launcher.receive(Update::Statuses(Ok(vec![HostStatus {
        name: "Laptop".into(),
        address: "10.8.0.2:47989".into(),
        info: None,
        error: Some("timeout".into()),
    }])));
    let row = &launcher.rows()[0];
    assert_eq!(row.header.state, HostState::Offline);
    let actions: Vec<_> = row.tiles.iter().map(|(action, _)| action.clone()).collect();
    assert_eq!(
        actions,
        [
            TileAction::Wake("10.8.0.2:47989".into()),
            TileAction::Retry("10.8.0.2:47989".into()),
            TileAction::Manage("10.8.0.2:47989".into())
        ]
    );
}

#[test]
fn statuses_request_catalogs_once_for_paired_hosts() {
    let (mut launcher, requests) = launcher();
    let host = info("192.168.1.120:47989", true);
    launcher
        .hosts
        .saved
        .push(("PC".into(), host.address.clone()));
    let status = || {
        Update::Statuses(Ok(vec![HostStatus {
            name: "PC".into(),
            address: "192.168.1.120:47989".into(),
            info: Some(info("192.168.1.120:47989", true)),
            error: None,
        }]))
    };
    launcher.receive(status());
    assert!(
        matches!(requests.try_recv(), Ok(Action::Catalog(address, _)) if address == "192.168.1.120:47989")
    );
    launcher.receive(status());
    assert!(
        requests.try_recv().is_err(),
        "a catalog already loading is not requested again"
    );
    assert!(launcher.rows()[0].header.loading);
}

#[test]
fn keyboard_tab_and_arrows_match_the_controller() {
    use slint::platform::Key;
    let (mut launcher, _requests) = launcher();
    launcher.normalize_focus();
    assert!(launcher.nav_key(&SharedString::from(Key::Tab)));
    assert_eq!(launcher.wall.focus.0, ROW_HOSTS);
    assert!(launcher.nav_key(&SharedString::from(Key::Backtab)));
    assert_eq!(launcher.wall.focus.0, ROW_HERO);
    // Typing on the wall searches; a key that types nothing is not handled.
    assert!(!launcher.nav_key(&SharedString::from(Key::F1)));
}

#[test]
fn typing_on_the_wall_filters_the_catalog_and_escape_clears_it() {
    use slint::platform::Key;
    let (mut launcher, _requests) = launcher();
    let host = info("gaming-pc:47989", true);
    online(
        &mut launcher,
        host.clone(),
        vec![app(1, "Steam"), app(2, "Desktop"), app(3, "Portal 2")],
    );
    let titles = |launcher: &Launcher| -> Vec<String> {
        launcher
            .rows()
            .iter()
            .flat_map(|row| row.tiles.iter())
            .filter(|(action, _)| matches!(action, TileAction::Play { .. }))
            .map(|(_, tile)| tile.title.to_string())
            .collect()
    };
    assert_eq!(titles(&launcher), ["Steam", "Desktop", "Portal 2"]);
    assert!(launcher.nav_key("p"));
    assert!(launcher.nav_key("O"));
    assert_eq!(titles(&launcher), ["Portal 2"]);
    // The add-computer row is hidden while searching; the match keeps the focus.
    assert_eq!(launcher.rows().len(), 1);
    assert_eq!(launcher.wall.focus, (ROW_HOSTS, 0));
    assert!(launcher.nav_key("x"));
    assert!(titles(&launcher).is_empty());
    assert!(matches!(
        launcher.rows()[0].tiles[0].0,
        TileAction::ClearSearch
    ));
    assert!(launcher.nav_key(&SharedString::from(Key::Backspace)));
    assert_eq!(titles(&launcher), ["Portal 2"]);
    assert!(launcher.nav_key(&SharedString::from(Key::Escape)));
    assert_eq!(titles(&launcher).len(), 3);
    assert!(launcher.wall.search.is_empty());
    // Sorting by name is a host preference.
    launcher.prefs.set_sorted(&host.id, true);
    assert_eq!(titles(&launcher), ["Desktop", "Portal 2", "Steam"]);
}

#[test]
fn a_host_that_offers_it_is_put_to_sleep_only_after_a_confirmation() {
    let address = "192.0.2.10:47989";
    let action_of = |launcher: &Launcher, label: &str| {
        launcher
            .sheet
            .as_ref()
            .and_then(|sheet| sheet.actions.iter().position(|(text, _)| text == label))
    };
    for (paired, extensions) in [(true, 0), (false, 1 << 10), (true, 1 << 10)] {
        let (mut launcher, requests) = launcher();
        let mut host = info(address, paired);
        // Bit 10 of the Rustyshine extensions: the host sleeps when this client asks.
        host.extensions = extensions;
        online(&mut launcher, host, vec![app(1, "Desktop")]);
        drain(&requests);
        launcher.host_menu(address);
        let item = action_of(&launcher, "Усыпить компьютер…");
        assert_eq!(item.is_some(), paired && extensions != 0);
        let Some(item) = item else { continue };
        launcher.sheet_action(item as i32, "");
        // The menu item only asks: nothing is sent before the confirmation.
        assert!(requests.try_recv().is_err());
        let confirm = action_of(&launcher, "Усыпить компьютер").unwrap();
        launcher.sheet_action(confirm as i32, "");
        assert!(matches!(requests.try_recv(), Ok(Action::Sleep(to)) if to == address));
    }
}

#[test]
fn a_host_that_offers_it_is_restarted_only_after_a_confirmation() {
    let address = "192.168.1.120:47989";
    let action_of = |launcher: &Launcher, label: &str| {
        launcher
            .sheet
            .as_ref()
            .and_then(|sheet| sheet.actions.iter().position(|(text, _)| text == label))
    };
    for offered in [false, true] {
        let (mut launcher, requests) = launcher();
        let mut host = info(address, true);
        // Bit 7 of the Rustyshine extensions: the host restarts for this client.
        host.extensions = if offered { 1 << 7 } else { 0 };
        online(&mut launcher, host, vec![app(1, "Desktop")]);
        drain(&requests);
        launcher.host_menu(address);
        let item = action_of(&launcher, "Перезагрузить компьютер…");
        assert_eq!(item.is_some(), offered);
        let Some(item) = item else { continue };
        launcher.sheet_action(item as i32, "");
        // The menu item only asks: nothing is sent before the confirmation.
        assert!(requests.try_recv().is_err());
        let confirm = action_of(&launcher, "Подтвердить перезагрузку").unwrap();
        launcher.sheet_action(confirm as i32, "");
        assert!(matches!(requests.try_recv(), Ok(Action::Restart(to)) if to == address));
    }
}
