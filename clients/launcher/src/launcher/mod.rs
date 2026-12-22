//! Launcher state without a window: what is shown, where the focus is and what an action does.
//! The Slint binding in `mod.rs` only copies the views out and forwards input here.
mod focus;
mod hosts;
mod pairing;
mod settings;
mod sheets;
#[cfg(test)]
pub(crate) mod tests;
mod updates;
mod wall;

use crate::backend::{Action, Sender};
use crate::locale::Language;
use crate::{Front, Page, Prefs};
use hosts::Hosts;
use pairing::Pairing;
use sheets::{SheetState, Step};
use slint::{ModelRc, SharedString, VecModel};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use wall::{HeroAction, TileAction, Wall};

pub const ROW_NAV: i32 = 0;
pub const ROW_HERO: i32 = 1;
pub const ROW_HOSTS: i32 = 2;

const SCAN_EVERY: Duration = Duration::from_secs(12);
const STATUS_EVERY: Duration = Duration::from_secs(6);
/// Behind another window the launcher scans and checks this many times less often.
const BEHIND: u32 = 5;

/// Where the launcher's window is for its user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    /// The window has the focus.
    Front,
    /// Another window has it; the launcher may still be seen beside it.
    Behind,
    /// Minimized: nobody sees it.
    Hidden,
}

/// What changed since the window last copied the views.
pub mod dirty {
    pub const ROWS: u16 = 1;
    pub const FOCUS: u16 = 2;
    pub const PAIR: u16 = 4;
    pub const SETTINGS: u16 = 8;
    pub const SHEET: u16 = 16;
    pub const STATUS: u16 = 32;
    pub const PAGE: u16 = 64;
    pub const LANGUAGE: u16 = 128;
    pub const SCROLL: u16 = 256;
    pub const ALL: u16 = u16::MAX;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Up,
    Down,
    Left,
    Right,
    Accept,
    Back,
    Menu,
    Refresh,
    PreviousPage,
    NextPage,
}

pub struct Launcher {
    tx: mpsc::Sender<Action>,
    sender: Sender,
    pub(crate) front: Box<dyn Front>,
    pub(crate) prefs: Prefs,
    pub(crate) ready: bool,
    busy: Option<&'static str>,
    /// A settings save is queued or running on the worker; see `autosave`.
    saving: bool,
    pub(crate) page: Page,
    pub(crate) hosts: Hosts,
    pub(crate) wall: Wall,
    pub(crate) polling: Polling,
    pairing: Option<Pairing>,
    sheet: Option<SheetState>,
    pub(crate) notice: String,
    pub(crate) gamepad: bool,
    pub(crate) close: bool,
    pub(crate) wants_focus: bool,
    sheet_epoch: i32,
    /// The worker could not load the stored state and waits for a retry or a reset.
    unavailable: bool,
    /// The user left the PIN page: the pairing's "cancelled" error is not an error to show.
    pairing_cancelled: bool,
    /// Set to stop waiting for a computer that is being woken.
    waking: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The front was told that the stored state is loaded (`Front::started`).
    started: bool,
    dirty: u16,
}

/// The periodic discovery and status checks.
#[derive(Default)]
pub(crate) struct Polling {
    pub(crate) scanning: bool,
    /// The wall says that a scan runs: the first one and those the user asked for. The
    /// periodic ones stay silent. A spinner redraws the window at the display's pace, and
    /// with four seconds of scan in every twelve the idle launcher drew a third of the time.
    pub(crate) scan_shown: bool,
    /// The launcher was in the background at the last tick: nothing periodic ran.
    away: bool,
    /// The launcher was behind another window at the last tick.
    behind: bool,
    pub(super) checking: bool,
    pub(super) last_scan: Option<Instant>,
    pub(super) last_check: Option<Instant>,
    /// Requests that run outside the serial worker (discovery, release check).
    pub(crate) wants_scan: bool,
}

fn text(value: impl Into<SharedString>) -> SharedString {
    value.into()
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

impl Launcher {
    pub fn new(tx: mpsc::Sender<Action>, sender: Sender, front: Box<dyn Front>) -> Self {
        Self {
            tx,
            sender,
            front,
            prefs: Prefs::default(),
            ready: false,
            busy: None,
            saving: false,
            page: Page::Home,
            hosts: Hosts::default(),
            wall: Wall::default(),
            polling: Polling::default(),
            pairing: None,
            sheet: None,
            notice: String::new(),
            gamepad: false,
            close: false,
            wants_focus: false,
            sheet_epoch: 0,
            unavailable: false,
            pairing_cancelled: false,
            waking: None,
            started: false,
            dirty: dirty::ALL,
        }
    }

    pub fn take_dirty(&mut self) -> u16 {
        std::mem::take(&mut self.dirty)
    }

    pub(crate) fn touch(&mut self, flags: u16) {
        self.dirty |= flags;
    }

    pub fn language(&self) -> Language {
        self.front.language()
    }

    pub fn tr<'a>(&self, source: &'a str) -> &'a str {
        self.language().text(source)
    }

    /// An error from the client core, in the interface language.
    fn user_error(&self, error: &anyhow::Error) -> String {
        self.language().message(&rustylight_app::user_error(error))
    }

    pub fn busy_text(&self) -> String {
        self.busy
            .map(|label| self.tr(label).to_owned())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    fn send(&mut self, action: Action) {
        let label = match &action {
            Action::Open(_) => "Подключаемся к компьютеру…",
            Action::Pair { .. } => "Ожидаем подтверждения PIN на хосте…",
            Action::Play(..) => "Сеанс открыт в окне трансляции",
            Action::TakeOver(..) => "Переносим сеанс на это устройство…",
            Action::End(..) => "Завершаем сеанс на хосте…",
            Action::Switch(..) => "Переключаем приложение на хосте…",
            Action::Wake(..) => "Будим компьютер…",
            Action::Rename(..)
            | Action::SetHidden(..)
            | Action::SetAutostart(..)
            | Action::SetSorted(..)
            | Action::SetAppPreset(..) => "Сохраняем настройки…",
            Action::Forget(_) => "Удаляем компьютер…",
            Action::Restart(_) => "Перезагружаем компьютер…",
            Action::Sleep(_) => "Усыпляем компьютер…",
            Action::RetryStart => "Открываем сохранённые данные…",
            Action::ResetSettings => "Сбрасываем настройки…",
            Action::ResetProfile => "Сбрасываем профиль…",
            // Background work keeps the notice the user is reading. Settings are saved by
            // `autosave`, which also tracks the save.
            Action::RefreshStatuses | Action::Catalog(..) | Action::SaveSettings(..) => {
                let _ = self.tx.send(action);
                return;
            }
        };
        self.notice.clear();
        if self.tx.send(action).is_ok() {
            self.busy = Some(label);
        } else {
            self.notice = self
                .tr("Служба приложения недоступна. Перезапустите Rustylight.")
                .into();
        }
        self.touch(dirty::STATUS | dirty::SETTINGS);
    }

    /// A scan the user waits for: at start, from the search tile or the controller. One
    /// that already runs silently is shown from here on.
    pub fn scan_requested(&mut self) {
        self.start_scan();
        if !self.polling.scan_shown {
            self.polling.scan_shown = true;
            self.touch(dirty::ROWS | dirty::STATUS);
        }
    }

    fn start_scan(&mut self) {
        if !self.polling.scanning {
            self.polling.scanning = true;
            self.polling.last_scan = Some(Instant::now());
            self.polling.wants_scan = true;
        }
    }

    /// Periodic work: discovery, host probes and catalogs of reachable paired hosts.
    pub fn tick(&mut self, now: Instant, presence: Presence) {
        // Nothing periodic runs behind the user's back: not under a stream that runs on its
        // own (Android), where a scan every twelve seconds shares the stream's Wi-Fi.
        if presence == Presence::Hidden || self.front.in_background() {
            self.polling.away = true;
            return;
        }
        let behind = presence == Presence::Behind;
        let came_forward = std::mem::replace(&mut self.polling.behind, behind) && !behind;
        if std::mem::take(&mut self.polling.away) || came_forward {
            // What the wall shows may be minutes old.
            self.polling.last_check = None;
        }
        if !self.ready || self.busy.is_some() || self.page != Page::Home {
            return;
        }
        // A launcher left open behind other windows keeps the wall roughly current
        // without a request to every computer every six seconds.
        let pace = if behind { BEHIND } else { 1 };
        if !self.polling.scanning
            && self
                .polling
                .last_scan
                .is_none_or(|at| now - at >= SCAN_EVERY * pace)
        {
            self.start_scan();
        }
        if !self.polling.checking
            && !self.hosts.saved.is_empty()
            && self
                .polling
                .last_check
                .is_none_or(|at| now - at >= STATUS_EVERY * pace)
        {
            self.polling.checking = true;
            self.polling.last_check = Some(now);
            self.send(Action::RefreshStatuses);
        }
    }

    pub fn go(&mut self, page: Page) {
        if self.sheet.is_some() || page == Page::Pair {
            return;
        }
        if self.page != page {
            if self.page == Page::Pair {
                self.cancel_pairing();
            }
            self.page = page;
            self.wants_focus = true;
            self.touch(dirty::PAGE | dirty::SETTINGS | dirty::FOCUS);
        }
    }

    /// Wake a computer and open it once it answers. Back stops waiting.
    fn wake(&mut self, address: String) {
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.waking = Some(cancelled.clone());
        self.send(Action::Wake(address, cancelled));
    }

    /// Returns false when there is nothing to go back to, so the platform may leave the app.
    pub fn back(&mut self) -> bool {
        // Back while a computer is being woken stops waiting for it.
        if let Some(waking) = self.waking.take() {
            waking.store(true, std::sync::atomic::Ordering::Release);
            self.pairing_cancelled = true;
            return true;
        }
        if self.sheet.take().is_some() {
            self.wants_focus = true;
            self.touch(dirty::SHEET);
            return true;
        }
        // A running request is not cancelled by leaving the page; its result arrives later.
        match self.page {
            Page::Home => {
                let lengths = self.row_lengths();
                let first = Self::first_content_row(&lengths);
                if self.wall.focus == (first, 0) {
                    return false;
                }
                self.wall.focus = (first, 0);
                self.scroll_to_focus();
                self.touch(dirty::FOCUS);
                true
            }
            Page::Pair | Page::Profiles | Page::Settings => {
                if self.page == Page::Pair {
                    self.cancel_pairing();
                }
                self.page = Page::Home;
                self.wants_focus = true;
                self.touch(dirty::PAGE | dirty::PAIR);
                true
            }
        }
    }

    pub fn activate(&mut self) {
        if self.sheet.is_some() || self.page != Page::Home {
            return;
        }
        let (row, col) = self.wall.focus;
        if row == ROW_NAV {
            self.go([Page::Home, Page::Profiles, Page::Settings][col.clamp(0, 2) as usize]);
            return;
        }
        if row == ROW_HERO {
            match self.hero_spec().actions.get(col as usize).cloned() {
                Some(HeroAction::Play { address, app }) => self.play(&address, app),
                Some(HeroAction::End(address, expected)) => self.confirm_end(&address, expected),
                Some(HeroAction::AddAddress) => self.prompt_address(),
                None => {}
            }
            return;
        }
        let Some((_, action)) = self.focused_tile() else {
            return;
        };
        match action {
            TileAction::AddAddress => self.prompt_address(),
            TileAction::ClearSearch => {
                self.wall.search.clear();
                self.touch(dirty::ROWS | dirty::FOCUS | dirty::STATUS);
            }
            TileAction::Discover => self.command(Command::Refresh),
            _ if self.busy.is_some() => {}
            TileAction::Play { address, app } => self.play(&address, app),
            TileAction::Pair(address) | TileAction::Connect(address) => {
                self.send(Action::Open(address))
            }
            TileAction::Wake(address) => self.wake(address),
            TileAction::Retry(address) => {
                if let Some(catalog) = self.hosts.catalogs.get_mut(&address) {
                    catalog.fetched = None;
                }
                self.send(Action::Open(address))
            }
            TileAction::Manage(address) => self.host_menu(&address),
        }
    }

    fn play(&mut self, address: &str, app: i32) {
        if self.busy.is_some() {
            return;
        }
        let info = self.info(address).cloned();
        match info {
            Some(info) if info.busy && info.current_game == app && info.session_elsewhere => {
                let title = self
                    .app_title(address, app)
                    .unwrap_or_else(|| self.tr("приложение").to_owned());
                self.show_sheet(SheetState {
                    title: format!("«{title}» — {}", self.tr("Идёт на другом устройстве")),
                    body: self
                        .tr("Трансляция на том устройстве завершится, игра продолжится здесь без перезапуска.")
                        .to_owned(),
                    input: None,
                    actions: vec![
                        (
                            self.tr("Продолжить здесь").to_owned(),
                            Step::TakeOver(address.to_owned(), app),
                        ),
                        (self.tr("Отмена").to_owned(), Step::Cancel),
                    ],
                    danger: false,
                });
            }
            Some(info) if info.busy && info.current_game == app => {
                self.send(Action::Play(address.to_owned(), app, true))
            }
            Some(info) if info.busy && info.current_game > 0 => {
                let current = self
                    .app_title(address, info.current_game)
                    .unwrap_or_else(|| self.tr("текущее приложение").to_owned());
                let next = self
                    .app_title(address, app)
                    .unwrap_or_else(|| self.tr("приложение").to_owned());
                self.show_sheet(SheetState {
                    title: format!("{} «{next}»?", self.tr("Переключиться на")),
                    body: format!(
                        "{} «{current}». {}",
                        self.tr("Сейчас на компьютере идёт"),
                        self.tr("Оно будет закрыто.")
                    ),
                    input: None,
                    actions: vec![
                        (
                            self.tr("Переключиться").to_owned(),
                            Step::Switch {
                                address: address.to_owned(),
                                expected: info.current_game,
                                app,
                            },
                        ),
                        (self.tr("Отмена").to_owned(), Step::Cancel),
                    ],
                    danger: false,
                });
            }
            _ => self.send(Action::Play(address.to_owned(), app, false)),
        }
    }
}
