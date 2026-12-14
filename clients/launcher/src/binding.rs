//! Binds the launcher state to the Slint window: models, timers, callbacks and input.
use crate::backend::{self, Host, Notify, Update};
use crate::launcher::{Command, Launcher, Presence, dirty};
use crate::locale::Language;
use crate::{
    Adapt, AppWindow, Front, HostRow, Page, SettingItem, SettingKind, SettingSection, TextEntry,
    Tile,
};
use anyhow::Result;
use slint::{
    ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel,
    platform::{Key, WindowEvent},
};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

/// Controller input that is not delivered as key events, e.g. SDL game controllers.
pub trait Controller {
    /// Commands since the last poll; `focused` tells whether the launcher window is active.
    fn poll(&mut self, focused: bool) -> Vec<Command>;
    fn connected(&self) -> bool;
}

/// How often the controllers are read. A read costs about a tenth of a millisecond on
/// Windows, and at the display's pace that was 62 wakeups a second and close to one
/// percent of a core in a launcher nobody touched. That pace is for buttons, which only
/// count while a controller is connected and the launcher has the focus. Otherwise the
/// timer has to notice the focus coming back, or a controller being plugged in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PadPace {
    /// A controller is connected and the launcher has the focus.
    Buttons,
    /// A controller is connected; another window has the focus.
    Background,
    /// No controller: the first state, which the first read corrects.
    #[default]
    Unplugged,
}

impl PadPace {
    fn interval(self) -> Duration {
        Duration::from_millis(match self {
            Self::Buttons => 16,
            Self::Background => 100,
            Self::Unplugged => 500,
        })
    }

    /// Whether this read may turn buttons into commands. The read that finds the focus
    /// back also finds the buttons pressed while another window had it, up to an interval
    /// ago: they were not meant for the launcher.
    fn takes_buttons(self, focused: bool) -> bool {
        focused && self != Self::Background
    }

    /// The state after a read, and the new interval when it changed.
    fn follow(&mut self, connected: bool, focused: bool) -> Option<Duration> {
        let next = match (connected, focused) {
            (true, true) => Self::Buttons,
            (true, false) => Self::Background,
            (false, _) => Self::Unplugged,
        };
        (std::mem::replace(self, next) != next).then(|| next.interval())
    }
}

/// Local network discovery; Android wraps it into a multicast lock.
pub type Discover = Arc<dyn Fn() -> Result<Vec<(String, String)>> + Send + Sync>;

pub struct Config {
    pub host: Box<dyn Host>,
    pub front: Box<dyn Front>,
    pub controller: Option<Box<dyn Controller>>,
    pub discover: Discover,
}

/// Row and tile models are updated in place so that focus and width animations survive
/// status refreshes.
#[derive(Default)]
struct Models {
    rows: Rc<VecModel<HostRow>>,
    tiles: HashMap<String, Rc<VecModel<Tile>>>,
    sections: Rc<VecModel<SettingSection>>,
    section_titles: Rc<VecModel<SharedString>>,
    section_items: HashMap<SharedString, Rc<VecModel<SettingItem>>>,
}

fn sync<T: Clone + PartialEq + 'static>(model: &VecModel<T>, items: Vec<T>) {
    if model.row_count() == items.len() {
        for (index, item) in items.into_iter().enumerate() {
            if model.row_data(index).as_ref() != Some(&item) {
                model.set_row_data(index, item);
            }
        }
    } else {
        model.set_vec(items);
    }
}

fn sync_keyed<T: Clone + PartialEq + 'static>(
    model: &VecModel<T>,
    items: Vec<T>,
    key: impl Fn(&T) -> &SharedString,
) {
    for index in (0..model.row_count()).rev() {
        if let Some(old) = model.row_data(index)
            && !items.iter().any(|item| key(item) == key(&old))
        {
            model.remove(index);
        }
    }
    let count = items.len();
    for (index, item) in items.into_iter().enumerate() {
        if let Some(old) = model.row_data(index)
            && key(&old) == key(&item)
        {
            if old != item {
                model.set_row_data(index, item);
            }
        } else {
            if let Some(previous) = (index + 1..model.row_count()).find(|&row| {
                model
                    .row_data(row)
                    .is_some_and(|old| key(&old) == key(&item))
            }) {
                model.remove(previous);
            }
            model.insert(index, item);
        }
    }
    while model.row_count() > count {
        model.remove(count);
    }
}

impl Models {
    fn update(&mut self, launcher: &Launcher) {
        let specs = launcher.rows();
        self.tiles
            .retain(|key, _| specs.iter().any(|spec| &spec.key == key));
        let rows = specs
            .into_iter()
            .map(|spec| {
                let tiles = self
                    .tiles
                    .entry(spec.key.clone())
                    .or_insert_with(|| Rc::new(VecModel::default()))
                    .clone();
                sync(
                    &tiles,
                    spec.tiles.into_iter().map(|(_, tile)| tile).collect(),
                );
                HostRow {
                    tiles: ModelRc::from(tiles),
                    ..spec.header
                }
            })
            .collect();
        sync(&self.rows, rows);
    }

    fn update_settings(&mut self, ui: &AppWindow, launcher: &Launcher) {
        let selected = ui.get_settings_section().max(0) as usize;
        let previous = self.sections.row_data(selected);
        let mut sections = launcher.sections();
        self.section_items
            .retain(|id, _| sections.iter().any(|section| section.id == id));
        for section in &mut sections {
            let items = self.section_items.entry(section.id.clone()).or_default();
            let incoming: Vec<_> = section.items.iter().collect();
            section.first_field = incoming
                .iter()
                .find(|item| item.enabled && item.kind != SettingKind::Note)
                .map(|item| item.key.clone())
                .unwrap_or_default();
            sync_keyed(items, incoming, |item| &item.key);
            section.items = ModelRc::from(items.clone());
        }
        let selected = previous
            .and_then(|old| sections.iter().position(|next| next.id == old.id))
            .unwrap_or_else(|| selected.min(sections.len().saturating_sub(1)));
        let titles = sections
            .iter()
            .map(|section| section.title.clone())
            .collect();
        let restore = sections.get(selected).map(|section| {
            let previous_section = ui.get_settings_field_section();
            let previous_field = ui.get_settings_field();
            if section.id == previous_section
                && section
                    .items
                    .iter()
                    .any(|row| row.enabled && row.key == previous_field)
            {
                previous_field
            } else {
                section.first_field.clone()
            }
        });
        sync_keyed(&self.sections, sections, |section| &section.id);
        sync(&self.section_titles, titles);
        let sections = ModelRc::from(self.sections.clone());
        if ui.get_sections() != sections {
            ui.set_sections(sections);
            ui.set_section_titles(ModelRc::from(self.section_titles.clone()));
        }
        ui.set_settings_section(selected as i32);
        ui.set_settings_restore_field(restore.unwrap_or_default());
    }
}

struct Shared {
    ui: slint::Weak<AppWindow>,
    launcher: RefCell<Launcher>,
    updates: mpsc::Receiver<Update>,
    discover: Discover,
    sender: backend::Sender,
    models: RefCell<Models>,
    controller: RefCell<Option<Box<dyn Controller>>>,
    focus_epoch: RefCell<i32>,
}

thread_local! {
    static SHARED: RefCell<Option<Rc<Shared>>> = const { RefCell::new(None) };
}

fn shared() -> Option<Rc<Shared>> {
    SHARED.with(|shared| shared.borrow().clone())
}

/// Moves queued worker updates into the launcher and copies what changed into the window.
fn pump() {
    let Some(shared) = shared() else {
        return;
    };
    let Some(ui) = shared.ui.upgrade() else {
        return;
    };
    let mut launcher = shared.launcher.borrow_mut();
    while let Ok(update) = shared.updates.try_recv() {
        launcher.receive(update);
    }
    if std::mem::take(&mut launcher.polling.wants_scan) {
        let discover = shared.discover.clone();
        let sender = shared.sender.clone();
        thread::spawn(move || {
            sender.send(Update::Discovered(discover()));
        });
    }
    apply(&ui, &mut launcher, &mut shared.models.borrow_mut());
    if std::mem::take(&mut launcher.wants_focus) {
        let mut epoch = shared.focus_epoch.borrow_mut();
        *epoch += 1;
        ui.set_focus_epoch(*epoch);
    }
    if launcher.close {
        let _ = slint::quit_event_loop();
    }
}

/// Shows the interface's `@tr` texts in this language; Russian is the source text itself.
pub(crate) fn select_language(language: Language) {
    let code = if language == Language::RUSSIAN {
        ""
    } else {
        language.code()
    };
    if let Err(error) = slint::select_bundled_translation(code) {
        log::warn!("Interface language {code:?} unavailable: {error:?}");
    }
    follow_han_fallback(code);
}

/// Chinese and Japanese share the Han characters, and the system's fallback font for them,
/// asked without a language, belongs to one of the two: on Windows a Japanese one, which lacks
/// simplified characters such as 设 and 电. Slint lays text out without a language, so the
/// fallback for Han follows the interface's language here. Fira Sans has no CJK at all.
fn follow_han_fallback(code: &str) {
    use slint::fontique_012::fontique::{FallbackKey, Script};
    let locale = match code {
        "zh" => "zh-CN",
        "ja" => "ja",
        _ => return,
    };
    let han = Script::from_bytes(*b"Hani");
    let mut collection = slint::fontique_012::shared_collection();
    let families: Vec<_> = collection.fallback_families((han, locale)).collect();
    if families.is_empty() {
        log::warn!("No system font for Han in {locale}: the default fallback stays");
        return;
    }
    collection.set_fallbacks(FallbackKey::new(han, None), families.into_iter());
}

fn apply(ui: &AppWindow, launcher: &mut Launcher, models: &mut Models) {
    let flags = launcher.take_dirty();
    if flags == 0 {
        return;
    }
    if flags & dirty::LANGUAGE != 0 {
        select_language(launcher.language());
    }
    if flags & dirty::PAGE != 0 {
        if ui.get_page() != launcher.page {
            log::info!("Launcher page: {:?}", launcher.page);
        }
        ui.set_page(launcher.page);
    }
    if flags & dirty::ROWS != 0 {
        models.update(launcher);
        let hero = launcher.hero();
        if ui.get_hero() != hero {
            ui.set_hero(hero);
        }
    }
    if flags & dirty::FOCUS != 0 {
        ui.set_focus_row(launcher.wall.focus.0);
        ui.set_focus_col(launcher.wall.focus.1);
    }
    if flags & dirty::SCROLL != 0 {
        ui.set_home_scroll(launcher.wall.scroll);
    }
    if flags & dirty::PAIR != 0 {
        ui.set_pair(launcher.pair_view());
    }
    if flags & dirty::SETTINGS != 0 {
        ui.set_stream(launcher.stream_view());
        models.update_settings(ui, launcher);
    }
    if flags & dirty::SHEET != 0 {
        ui.set_sheet(launcher.sheet_view());
    }
    if flags & dirty::STATUS != 0 {
        ui.set_busy(launcher.busy_text().into());
        ui.set_notice(launcher.notice.clone().into());
        ui.set_gamepad(launcher.gamepad);
    }
    if flags & dirty::SETTINGS != 0 {
        ui.set_settings_restore_epoch(ui.get_settings_restore_epoch().wrapping_add(1));
    }
}

/// Runs `edit` on the launcher, then refreshes the window.
fn with_launcher<R>(edit: impl FnOnce(&mut Launcher, &AppWindow) -> R) -> Option<R> {
    let shared = shared()?;
    let ui = shared.ui.upgrade()?;
    let result = {
        let mut launcher = shared.launcher.borrow_mut();
        launcher.wall.scroll = ui.get_home_scroll();
        let size = ui.window().size().to_logical(ui.window().scale_factor());
        launcher.wall.view_height = size.height;
        launcher.wall.compact = size.width < 720.;
        launcher.wall.inset_top = ui.global::<Adapt>().get_inset_top();
        edit(&mut launcher, &ui)
    };
    pump();
    Some(result)
}

fn press(ui: &AppWindow, key: Key) {
    let text: SharedString = key.into();
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

#[cfg(not(any(target_os = "android", all(target_os = "linux", target_arch = "arm"))))]
fn window_focused(ui: &AppWindow) -> bool {
    use slint::winit_030::WinitWindowAccessor;
    ui.window()
        .with_winit_window(|window| window.has_focus())
        .unwrap_or(true)
}

/// Android and the TV platforms run the launcher full screen; only the desktop loses focus.
#[cfg(any(target_os = "android", all(target_os = "linux", target_arch = "arm")))]
fn window_focused(_: &AppWindow) -> bool {
    true
}

#[cfg(not(any(target_os = "android", all(target_os = "linux", target_arch = "arm"))))]
fn native_display(ui: &AppWindow) -> Option<((u32, u32), Option<u32>)> {
    use slint::winit_030::WinitWindowAccessor;
    ui.window()
        .with_winit_window(|window| {
            window.current_monitor().map(|monitor| {
                let size = monitor.size();
                (
                    (size.width & !1, size.height & !1),
                    monitor
                        .refresh_rate_millihertz()
                        .map(|rate| (rate + 500) / 1000),
                )
            })
        })
        .flatten()
}

/// Android and the TV platforms report the display through `Front::display` themselves.
#[cfg(any(target_os = "android", all(target_os = "linux", target_arch = "arm")))]
fn native_display(_: &AppWindow) -> Option<((u32, u32), Option<u32>)> {
    None
}

/// System Back (Android's back gesture). Returns false when the launcher has nothing to go
/// back to, so the platform may leave the app. Must run on the UI thread.
pub fn back() -> bool {
    with_launcher(|launcher, _| launcher.back()).unwrap_or(false)
}

/// A session that runs outside the launcher's worker (Android's player activity) ended; `error`
/// is its failure, shown in the launcher. Call on the UI thread.
pub fn session_ended(error: Option<String>) {
    with_launcher(|launcher, _| launcher.session_ended(error));
}

/// Controller commands: the home wall uses its own focus model, forms use the focus chain.
pub fn controller(command: Command) {
    let event = with_launcher(|launcher, ui| {
        let wall = launcher.page == Page::Home && !launcher.sheet_open();
        let key = match command {
            Command::Back => {
                launcher.back();
                return None;
            }
            Command::PreviousPage | Command::NextPage if !launcher.sheet_open() => {
                launcher.command(command);
                return None;
            }
            _ if wall => {
                launcher.command(command);
                return None;
            }
            Command::Up => Key::Backtab,
            Command::Down => Key::Tab,
            Command::Left => Key::LeftArrow,
            Command::Right => Key::RightArrow,
            Command::Accept => Key::Return,
            _ => return None,
        };
        Some((ui.clone_strong(), key))
    });
    // A synthetic key may synchronously invoke a form callback which also borrows the launcher.
    if let Some((ui, key)) = event.flatten() {
        press(&ui, key);
    }
}

/// Up/Down that no control used walk the focus chain, so a TV remote moves through forms the
/// same way the gamepad does (see `controller`).
fn bind_focus_steps(ui: &AppWindow) {
    let weak = ui.as_weak();
    ui.on_step_focus(move |forward| {
        if let Some(ui) = weak.upgrade() {
            press(&ui, if forward { Key::Tab } else { Key::Backtab });
        }
    });
}

type TextEntryHook = Box<dyn Fn(bool)>;

thread_local! {
    static TEXT_ENTRY: RefCell<Option<TextEntryHook>> = const { RefCell::new(None) };
}

/// Called with true when a text field gains focus and false when it loses it, on the UI
/// thread. A TV platform opens its on-screen keyboard for it; set before [`run`].
pub fn on_text_entry(hook: impl Fn(bool) + 'static) {
    TEXT_ENTRY.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

fn bind(ui: &AppWindow) {
    bind_focus_steps(ui);
    ui.global::<TextEntry>().on_focused(|focused| {
        TEXT_ENTRY.with(|slot| {
            if let Some(hook) = slot.borrow().as_ref() {
                hook(focused);
            }
        });
    });
    ui.on_setting_focused(|key| log::info!("Launcher setting focus: {key}"));
    ui.on_nav_key(|key| with_launcher(|launcher, _| launcher.nav_key(&key)).unwrap_or(false));
    ui.on_hover(|row, col| {
        with_launcher(|launcher, _| launcher.set_hover(row, col));
    });
    ui.on_activate(|| {
        with_launcher(|launcher, _| launcher.activate());
    });
    ui.on_menu(|| {
        with_launcher(|launcher, _| launcher.menu());
    });
    ui.on_go(|page| {
        with_launcher(|launcher, _| launcher.go(page));
    });
    ui.on_back(|| {
        with_launcher(|launcher, _| launcher.back());
    });
    ui.on_pair_renew(|| {
        with_launcher(|launcher, _| launcher.renew_pin());
    });
    ui.on_sheet_action(|index, input| {
        with_launcher(|launcher, _| launcher.sheet_action(index, &input));
    });
    ui.on_pick_preset(|index| {
        with_launcher(|launcher, _| launcher.edit_settings(|front| front.pick_preset(index)));
    });
    ui.on_set_choice(|key, index| {
        with_launcher(|launcher, _| launcher.edit_settings(|front| front.set_choice(&key, index)));
        log::info!("Launcher setting edited: {key}");
    });
    ui.on_set_flag(|key, value| {
        with_launcher(|launcher, _| launcher.edit_settings(|front| front.set_flag(&key, value)));
        log::info!("Launcher setting edited: {key}");
    });
    ui.on_set_level(|key, value| {
        with_launcher(|launcher, _| launcher.edit_settings(|front| front.set_level(&key, value)));
    });
    ui.on_setting_action(|key| {
        with_launcher(|launcher, _| launcher.setting_action(&key));
    });
    ui.on_toggle_fullscreen(|| {
        with_launcher(|_, ui| {
            let window = ui.window();
            window.set_fullscreen(!window.is_fullscreen());
        });
    });
}

/// Creates the launcher window and runs it until the window closes or a session asks the
/// launcher to exit.
pub fn run(config: Config) -> Result<()> {
    let ui = AppWindow::new()?;
    ui.set_tv(config.front.is_tv());
    let (updates_tx, updates) = mpsc::channel();
    let notify: Notify = Arc::new(|| {
        let _ = slint::invoke_from_event_loop(pump);
    });
    let sender = backend::Sender::new(updates_tx, notify);
    let requests = backend::start(config.host, sender.clone());

    let mut launcher = Launcher::new(requests, sender.clone(), config.front);
    launcher.gamepad = config.controller.as_ref().is_some_and(|c| c.connected());
    launcher.scan_requested();

    bind(&ui);
    SHARED.with(|slot| {
        *slot.borrow_mut() = Some(Rc::new(Shared {
            ui: ui.as_weak(),
            launcher: RefCell::new(launcher),
            updates,
            discover: config.discover,
            sender,
            models: RefCell::new(Models::default()),
            controller: RefCell::new(config.controller),
            focus_epoch: RefCell::new(0),
        }))
    });
    if let Some(shared) = shared() {
        ui.set_rows(ModelRc::from(shared.models.borrow().rows.clone()));
    }
    pump();

    let mut display_known = false;
    let ticker = Timer::default();
    ticker.start(TimerMode::Repeated, Duration::from_millis(500), move || {
        with_launcher(|launcher, ui| {
            // After the stored state is loaded: a front may fit an unchosen profile to
            // the screen, and a load after that would put the stored one back.
            if !display_known
                && launcher.ready
                && let Some((size, rate)) = native_display(ui)
            {
                display_known = true;
                launcher.edit_settings(|front| front.display(size, rate));
            }
            let presence = if ui.window().is_minimized() {
                Presence::Hidden
            } else if window_focused(ui) {
                Presence::Front
            } else {
                Presence::Behind
            };
            launcher.tick(Instant::now(), presence);
        });
    });
    // Android and the TV platforms take their controllers as key events: no timer there.
    let pad = Rc::new(Timer::default());
    let connected = shared().and_then(|shared| {
        let controller = shared.controller.borrow();
        controller.as_ref().map(|controller| controller.connected())
    });
    if let Some(connected) = connected {
        let timer = Rc::downgrade(&pad);
        let mut pace = PadPace::default();
        pace.follow(connected, true);
        pad.start(TimerMode::Repeated, pace.interval(), move || {
            let Some(shared) = shared() else {
                return;
            };
            let Some(ui) = shared.ui.upgrade() else {
                return;
            };
            let focused = window_focused(&ui);
            let (commands, connected) = {
                let mut controller = shared.controller.borrow_mut();
                let Some(controller) = controller.as_mut() else {
                    return;
                };
                let commands = controller.poll(pace.takes_buttons(focused));
                (commands, controller.connected())
            };
            if let Some(interval) = pace.follow(connected, focused)
                && let Some(timer) = timer.upgrade()
            {
                timer.set_interval(interval);
            }
            if shared.launcher.borrow().gamepad != connected {
                with_launcher(|launcher, _| {
                    launcher.gamepad = connected;
                    launcher.touch(dirty::STATUS);
                });
            }
            for command in commands {
                controller(command);
            }
        });
    }

    // The first rendered frame: the window is up and takes keys. The Android TV smoke test
    // waits for this line; keys sent earlier reach a window that is not ready yet.
    let first_frame = std::sync::Once::new();
    let _ = ui.window().set_rendering_notifier(move |state, _| {
        if matches!(state, slint::RenderingState::AfterRendering) {
            first_frame.call_once(|| log::info!("Launcher ready"));
        }
    });
    ui.run()?;
    if let Some(shared) = SHARED.with(|slot| slot.borrow_mut().take()) {
        finish_saving(&shared);
    }
    Ok(())
}

/// How long a closing launcher waits for a setting that is still being saved.
const SAVE_ON_EXIT: Duration = Duration::from_secs(2);

/// A setting changed just before the window closed is still on its way to the disk, and the
/// worker ends with the process. Waits for that save and for what was changed while it ran.
fn finish_saving(shared: &Shared) {
    let deadline = Instant::now() + SAVE_ON_EXIT;
    let mut launcher = shared.launcher.borrow_mut();
    while launcher.is_saving() {
        match shared
            .updates
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(update) => launcher.receive(update),
            Err(_) => {
                log::warn!("Settings were still being saved when the launcher closed");
                break;
            }
        }
    }
}

// Slint's software renderer draws the README picture. The webOS build (32-bit ARM Linux)
// leaves that renderer out, like Android, so the picture is drawn on the desktop only.
#[cfg(all(
    test,
    not(any(target_os = "android", all(target_os = "linux", target_arch = "arm")))
))]
mod readme;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::tests::{StubFront, launcher};
    use i_slint_backend_testing::ElementHandle;

    thread_local! {
        static PLATFORM: () = i_slint_backend_testing::init_no_event_loop();
    }

    fn window(width: f32, height: f32) -> AppWindow {
        PLATFORM.with(|_| {});
        let ui = AppWindow::new().unwrap();
        ui.window().set_size(slint::LogicalSize::new(width, height));
        ui
    }

    fn show(ui: &AppWindow, launcher: &mut Launcher) {
        let mut models = Models::default();
        ui.set_rows(ModelRc::from(models.rows.clone()));
        launcher.touch(dirty::ALL);
        apply(ui, launcher, &mut models);
    }

    fn test_settings(launcher: &mut Launcher, checked: bool) {
        launcher.edit_settings(|front| {
            front.any().downcast_mut::<StubFront>().unwrap().sections = vec![SettingSection {
                id: "display".into(),
                title: "Display".into(),
                items: ModelRc::new(VecModel::from(vec![SettingItem {
                    key: "refresh-rate".into(),
                    label: "Match stream refresh rate".into(),
                    kind: SettingKind::Toggle,
                    checked,
                    enabled: true,
                    ..SettingItem::default()
                }])),
                ..SettingSection::default()
            }];
        });
    }

    fn settings_toggle_fixture() -> (AppWindow, Launcher, Models, Rc<RefCell<Vec<bool>>>) {
        let ui = window(960., 540.);
        let (mut launcher, _) = launcher();
        let mut models = Models::default();
        launcher.go(Page::Settings);
        test_settings(&mut launcher, false);
        launcher.touch(dirty::ALL);
        apply(&ui, &mut launcher, &mut models);
        launcher.wants_focus = false;
        bind_focus_steps(&ui);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let calls = changes.clone();
        ui.on_set_flag(move |key, enabled| {
            assert_eq!(key, "refresh-rate");
            calls.borrow_mut().push(enabled);
        });
        // The page opens on its section tab; the toggle is the next stop.
        press(&ui, Key::DownArrow);
        (ui, launcher, models, changes)
    }

    #[test]
    fn controllers_are_read_at_the_display_pace_only_with_a_controller_and_the_focus() {
        let ms = Duration::from_millis;
        let mut pace = PadPace::default();
        assert_eq!(pace.interval(), ms(500));
        // Nothing changed: the timer keeps its interval.
        assert_eq!(pace.follow(false, true), None);
        // Plugged in under the focused launcher: its buttons count from that read on.
        assert!(pace.takes_buttons(true));
        assert_eq!(pace.follow(true, true), Some(ms(16)));
        assert_eq!(pace.follow(true, true), None);
        // Another window takes the focus, and the buttons with it.
        assert!(!pace.takes_buttons(false));
        assert_eq!(pace.follow(true, false), Some(ms(100)));
        // The read that finds the focus back also finds what was pressed meanwhile.
        assert!(!pace.takes_buttons(true));
        assert_eq!(pace.follow(true, true), Some(ms(16)));
        assert!(pace.takes_buttons(true));
        // Unplugged, or closed for a stream window: only a new controller matters.
        assert_eq!(pace.follow(false, true), Some(ms(500)));
        assert_eq!(pace.follow(false, false), None);
    }

    /// There is no Save button to start from: the page opens on its list of sections.
    #[test]
    fn settings_open_on_the_list_of_sections() {
        for (width, compact) in [(960., false), (660., true)] {
            let ui = window(width, 540.);
            // The window reports its width to `Adapt` later, with the first events; both agree.
            ui.window().dispatch_event(WindowEvent::Resized {
                size: slint::LogicalSize::new(width, 540.),
            });
            ui.global::<Adapt>().set_width(width);
            assert_eq!(ui.global::<Adapt>().get_compact(), compact);
            let (mut launcher, _) = launcher();
            let mut models = Models::default();
            launcher.go(Page::Settings);
            launcher.edit_settings(|front| {
                front.any().downcast_mut::<StubFront>().unwrap().sections = ["display", "sound"]
                    .map(|id| SettingSection {
                        id: id.into(),
                        title: id.into(),
                        items: ModelRc::new(VecModel::from(vec![SettingItem {
                            key: format!("{id}-flag").into(),
                            kind: SettingKind::Toggle,
                            enabled: true,
                            ..SettingItem::default()
                        }])),
                        ..SettingSection::default()
                    })
                    .to_vec();
            });
            launcher.touch(dirty::ALL);
            apply(&ui, &mut launcher, &mut models);
            bind_focus_steps(&ui);
            press(&ui, Key::RightArrow);
            if compact {
                assert_eq!(ui.get_settings_section(), 1, "the section picker steps");
            } else {
                assert_eq!(ui.get_settings_field(), "display-flag", "the tab opens");
            }
        }
    }

    #[test]
    fn settings_toggle_keeps_focus_after_change() {
        let (ui, mut launcher, mut models, changes) = settings_toggle_fixture();
        press(&ui, Key::Return);
        assert_eq!(*changes.borrow(), [true]);
        test_settings(&mut launcher, true);
        apply(&ui, &mut launcher, &mut models);
        press(&ui, Key::Return);
        assert_eq!(*changes.borrow(), [true, false]);
    }

    #[test]
    fn settings_background_update_keeps_focus() {
        let (ui, mut launcher, mut models, changes) = settings_toggle_fixture();
        launcher.receive(Update::Statuses(Ok(vec![])));
        apply(&ui, &mut launcher, &mut models);
        press(&ui, Key::Return);
        assert_eq!(*changes.borrow(), [true]);
    }

    #[test]
    fn settings_arrows_move_between_tabs_and_fields() {
        let (ui, _, _, changes) = settings_toggle_fixture();
        assert_eq!(ui.get_settings_field(), "refresh-rate");
        press(&ui, Key::LeftArrow);
        assert!(ui.get_settings_field().is_empty());
        press(&ui, Key::RightArrow);
        press(&ui, Key::Return);
        assert_eq!(*changes.borrow(), [true]);
    }

    #[test]
    fn settings_keeps_focused_field_when_switching_to_compact() {
        let (ui, _, _, changes) = settings_toggle_fixture();
        ui.global::<Adapt>().set_width(660.);
        assert!(ui.global::<Adapt>().get_compact());
        press(&ui, Key::Return);
        assert_eq!(*changes.borrow(), [true]);
    }

    #[test]
    fn settings_returns_to_navigation_when_leaving_compact_mode() {
        let (ui, _, _, changes) = settings_toggle_fixture();
        press(&ui, Key::LeftArrow);
        ui.global::<Adapt>().set_width(660.);
        assert!(ui.global::<Adapt>().get_compact());
        press(&ui, Key::RightArrow);
        ui.global::<Adapt>().set_width(960.);
        assert!(!ui.global::<Adapt>().get_compact());
        press(&ui, Key::RightArrow);
        press(&ui, Key::Return);
        assert_eq!(*changes.borrow(), [true]);
    }

    #[test]
    fn controller_accept_edits_focused_setting() {
        let (ui, launcher, models, _) = settings_toggle_fixture();
        let (updates_tx, updates) = mpsc::channel();
        let shared = Rc::new(Shared {
            ui: ui.as_weak(),
            launcher: RefCell::new(launcher),
            updates,
            discover: Arc::new(|| Ok(Vec::new())),
            sender: backend::Sender::new(updates_tx, Arc::new(|| {})),
            models: RefCell::new(models),
            controller: RefCell::new(None),
            focus_epoch: RefCell::new(0),
        });
        SHARED.with(|slot| *slot.borrow_mut() = Some(shared.clone()));
        bind(&ui);
        controller(Command::Accept);
        SHARED.with(|slot| slot.borrow_mut().take());
        assert!(shared.launcher.borrow().is_dirty());
    }

    #[test]
    fn settings_moves_to_an_available_field_when_focused_field_is_removed() {
        let (ui, mut launcher, mut models, _) = settings_toggle_fixture();
        launcher.edit_settings(|front| {
            front.any().downcast_mut::<StubFront>().unwrap().sections[0].items =
                ModelRc::new(VecModel::from(vec![
                    SettingItem {
                        kind: SettingKind::Note,
                        label: "Display settings".into(),
                        ..Default::default()
                    },
                    SettingItem {
                        kind: SettingKind::Toggle,
                        key: "fallback".into(),
                        enabled: true,
                        ..Default::default()
                    },
                ]));
        });
        apply(&ui, &mut launcher, &mut models);
        let key = Rc::new(RefCell::new(SharedString::default()));
        let selected = key.clone();
        ui.on_set_flag(move |value, _| *selected.borrow_mut() = value);
        press(&ui, Key::Return);
        assert_eq!(*key.borrow(), "fallback");
    }

    #[test]
    fn profile_hdr_toggle_off_moves_focus_to_neighbour() {
        let ui = window(960., 540.);
        let (mut launcher, _) = launcher();
        launcher.go(Page::Profiles);
        show(&ui, &mut launcher);
        bind_focus_steps(&ui);
        let mut view = ui.get_stream();
        view.hdr = true;
        ui.set_stream(view);
        let flags = Rc::new(RefCell::new(Vec::new()));
        let calls = flags.clone();
        ui.on_set_flag(move |key, enabled| calls.borrow_mut().push((key, enabled)));
        for _ in 0..6 {
            press(&ui, Key::DownArrow);
        }
        press(&ui, Key::Return);
        assert_eq!(*flags.borrow(), [("hdr".into(), false)]);
        let mut view = ui.get_stream();
        view.hdr = false;
        ui.set_stream(view);
        press(&ui, Key::Return);
        assert_eq!(
            *flags.borrow(),
            [("hdr".into(), false), ("full-range".into(), true)]
        );
    }

    fn show_test_sheet(ui: &AppWindow, actions: &[&str], input: bool) -> Rc<RefCell<Vec<i32>>> {
        ui.set_sheet(crate::Sheet {
            visible: true,
            input_visible: input,
            input_label: "Computer name".into(),
            actions: ModelRc::new(VecModel::from(
                actions
                    .iter()
                    .copied()
                    .map(SharedString::from)
                    .collect::<Vec<_>>(),
            )),
            ..Default::default()
        });
        bind_focus_steps(ui);
        let indices = Rc::new(RefCell::new(Vec::new()));
        let calls = indices.clone();
        ui.on_sheet_action(move |index, _| calls.borrow_mut().push(index));
        indices
    }

    /// A pointer click in the middle of the control with this accessible label.
    fn click(ui: &AppWindow, label: &str) {
        let element = ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap_or_else(|| panic!("missing {label}"));
        let corner = element.absolute_position();
        let size = element.size();
        let position =
            slint::LogicalPosition::new(corner.x + size.width / 2., corner.y + size.height / 2.);
        let button = slint::platform::PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    }

    /// The focus scope of a control lies over its touch area and used to take the first press
    /// for itself: a control that was not focused needed a second click.
    #[test]
    fn one_click_activates_a_dialog_button_that_is_not_focused() {
        let ui = window(960., 540.);
        let indices = show_test_sheet(&ui, &["Confirm", "Cancel"], false);
        click(&ui, "Cancel");
        assert_eq!(*indices.borrow(), [1]);
        click(&ui, "Confirm");
        assert_eq!(*indices.borrow(), [1, 0]);
    }

    #[test]
    fn one_click_changes_a_setting_that_is_not_focused() {
        let ui = window(960., 540.);
        let (mut launcher, _) = launcher();
        let mut models = Models::default();
        launcher.go(Page::Settings);
        test_settings(&mut launcher, false);
        launcher.touch(dirty::ALL);
        apply(&ui, &mut launcher, &mut models);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let calls = changes.clone();
        ui.on_set_flag(move |_, enabled| calls.borrow_mut().push(enabled));
        click(&ui, "Match stream refresh rate");
        assert_eq!(*changes.borrow(), [true]);
    }

    #[test]
    fn dialog_traps_focus_on_arrows() {
        let ui = window(960., 540.);
        let indices = show_test_sheet(&ui, &["Confirm", "Cancel"], false);
        for key in [
            Key::UpArrow,
            Key::Return,
            Key::RightArrow,
            Key::Return,
            Key::LeftArrow,
            Key::Return,
            Key::DownArrow,
            Key::Return,
        ] {
            press(&ui, key);
        }
        assert_eq!(*indices.borrow(), [1, 0, 1, 0]);
    }

    #[test]
    fn text_field_down_moves_to_buttons() {
        let ui = window(960., 540.);
        let indices = show_test_sheet(&ui, &["Save", "Cancel"], true);
        press(&ui, Key::DownArrow);
        press(&ui, Key::RightArrow);
        press(&ui, Key::Return);
        assert_eq!(*indices.borrow(), [1]);
    }

    #[test]
    fn text_field_keeps_cursor_arrows_and_accepts_return() {
        let ui = window(960., 540.);
        show_test_sheet(&ui, &["Save", "Cancel"], true);
        let submitted = Rc::new(RefCell::new(None));
        let result = submitted.clone();
        ui.on_sheet_action(move |index, input| *result.borrow_mut() = Some((index, input)));
        let type_text = |value: &str| {
            let text = SharedString::from(value);
            ui.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            ui.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
        };
        type_text("a");
        type_text("b");
        press(&ui, Key::LeftArrow);
        type_text("x");
        press(&ui, Key::Return);
        assert_eq!(*submitted.borrow(), Some((0, "axb".into())));
    }

    #[test]
    fn held_center_does_not_activate_twice() {
        let ui = window(960., 540.);
        let indices = show_test_sheet(&ui, &["Confirm", "Cancel"], false);
        let text = SharedString::from(Key::Return);
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyPressRepeated { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
        assert_eq!(*indices.borrow(), [0]);
    }

    fn computer_menu() -> (Launcher, mpsc::Receiver<backend::Action>) {
        let (mut launcher, requests) = launcher();
        launcher
            .hosts
            .saved
            .push(("Laptop".into(), "10.8.0.2:47989".into()));
        launcher.wall.focus = (2, 0);
        launcher.command(Command::Menu);
        assert_eq!(launcher.sheet_view().actions.row_count(), 6);
        (launcher, requests)
    }

    #[test]
    fn chained_dialog_receives_focus() {
        for steps in [2, 4] {
            let ui = window(960., 540.);
            let (mut launcher, requests) = computer_menu();
            show(&ui, &mut launcher);
            let launcher = Rc::new(RefCell::new(launcher));
            let running = launcher.clone();
            ui.on_sheet_action(move |index, input| {
                running.borrow_mut().sheet_action(index, &input)
            });
            bind_focus_steps(&ui);

            for _ in 0..steps {
                press(&ui, Key::DownArrow);
            }
            press(&ui, Key::Return);
            let mut models = Models::default();
            apply(&ui, &mut launcher.borrow_mut(), &mut models);
            if steps == 2 {
                assert_eq!(ui.get_sheet().title, "Имя компьютера");
                let text = SharedString::from("x");
                ui.window()
                    .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                ui.window()
                    .dispatch_event(WindowEvent::KeyReleased { text });
                press(&ui, Key::Return);
                assert!(
                    matches!(requests.try_recv(), Ok(backend::Action::Rename(_, name)) if name.contains('x'))
                );
            } else {
                assert!(ui.get_sheet().title.starts_with("Удалить"));
                press(&ui, Key::Return);
                assert!(matches!(
                    requests.try_recv(),
                    Ok(backend::Action::Forget(_))
                ));
            }
        }
    }

    #[test]
    fn invalid_address_submission_refocuses_the_text_field() {
        let ui = window(960., 540.);
        let (mut launcher, requests) = launcher();
        launcher.normalize_focus();
        launcher.command(Command::Accept);
        show(&ui, &mut launcher);
        let launcher = Rc::new(RefCell::new(launcher));
        let running = launcher.clone();
        ui.on_sheet_action(move |index, input| running.borrow_mut().sheet_action(index, &input));

        press(&ui, Key::DownArrow);
        press(&ui, Key::Return);
        apply(&ui, &mut launcher.borrow_mut(), &mut Models::default());
        assert!(ui.get_sheet().visible);
        assert!(requests.try_recv().is_err());
        let text = SharedString::from("10.0.0.2");
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
        press(&ui, Key::Return);
        assert!(
            matches!(requests.try_recv(), Ok(backend::Action::Open(address)) if address == "10.0.0.2")
        );
    }

    #[test]
    fn dialog_buttons_fit_960x540() {
        let ui = window(960., 540.);
        let (mut launcher, _) = computer_menu();
        show(&ui, &mut launcher);
        let mut previous_y = -1.;
        for label in ui.get_sheet().actions.iter() {
            let button = ElementHandle::find_by_accessible_label(&ui, &label)
                .next()
                .unwrap_or_else(|| panic!("missing {label}"));
            let position = button.absolute_position();
            let size = button.size();
            assert!(
                position.x >= 180. && position.x + size.width <= 780.,
                "{label} exceeds the sheet width"
            );
            assert!(
                position.y >= 0. && position.y + size.height <= 540.,
                "{label} exceeds the screen height"
            );
            assert!(
                position.y > previous_y,
                "{label} was not placed in the vertical list"
            );
            previous_y = position.y;
        }
    }

    #[test]
    fn dialog_switches_to_vertical_when_long_buttons_do_not_fit_one_row() {
        let ui = window(960., 540.);
        let first = "Повторить подключение к сохранённому компьютеру";
        let second = "Удалить компьютер и его сохранённое сопряжение";
        show_test_sheet(&ui, &[first, second], false);
        let button = |label: &str| {
            ElementHandle::find_by_accessible_label(&ui, label)
                .next()
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let first = button(first);
        let second = button(second);
        assert!(second.absolute_position().y > first.absolute_position().y);
        assert!(second.absolute_position().x + second.size().width <= 780.);
    }

    #[test]
    fn dialog_scrolls_to_last_action_in_a_short_window() {
        let ui = window(960., 360.);
        ui.window().dispatch_event(WindowEvent::Resized {
            size: slint::LogicalSize::new(960., 360.),
        });
        let (mut launcher, _) = computer_menu();
        show(&ui, &mut launcher);
        press(&ui, Key::UpArrow);
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(250));
        let last = ElementHandle::find_by_accessible_label(&ui, "Закрыть")
            .next()
            .unwrap();
        assert!(last.absolute_position().y + last.size().height <= 360.);
    }

    #[test]
    fn pairing_pin_and_actions_fit_on_a_short_tv_window() {
        let width = 960.;
        let height = 540.;
        let ui = window(width, height);
        ui.window().dispatch_event(WindowEvent::Resized {
            size: slint::LogicalSize::new(width, height),
        });
        ui.set_tv(true);
        ui.set_pair(crate::PairView {
            host: "Rustyshine Android Lab".into(),
            address: "10.0.2.2:48994".into(),
            digits: ModelRc::new(VecModel::from(
                ["1", "2", "3", "4"].map(SharedString::from).to_vec(),
            )),
            waiting: true,
            has_qr: true,
            ..Default::default()
        });
        let backs = Rc::new(RefCell::new(0));
        let back_event = backs.clone();
        ui.on_back(move || *back_event.borrow_mut() += 1);
        ui.set_page(crate::Page::Pair);
        press(&ui, Key::Return);
        assert_eq!(*backs.borrow(), 1);
        for english in [false, true] {
            select_language(if english {
                Language::from_code("en").unwrap()
            } else {
                Language::RUSSIAN
            });
            let labels = if english {
                ["PIN", "Cancel", "Pairing QR code"]
            } else {
                ["PIN", "Отменить", "QR-код сопряжения"]
            };
            for label in labels {
                let element = ElementHandle::find_by_accessible_label(&ui, label)
                    .next()
                    .unwrap_or_else(|| panic!("missing {label}"));
                let bottom = element.absolute_position().y + element.size().height;
                assert!(bottom <= height, "{label} ends at {bottom}px");
            }
        }
    }

    #[test]
    fn tv_center_tap_activates_and_a_hold_opens_the_menu_once() {
        let ui = window(960., 540.);
        let (mut launcher, _) = launcher();
        launcher.normalize_focus();
        show(&ui, &mut launcher);
        ui.set_tv(true);
        let actions = Rc::new(RefCell::new(Vec::new()));
        let nav = actions.clone();
        ui.on_nav_key(move |key| {
            assert_eq!(key, SharedString::from(Key::Return));
            nav.borrow_mut().push("accept");
            true
        });
        let menus = actions.clone();
        ui.on_menu(move || menus.borrow_mut().push("menu"));
        let text = SharedString::from(Key::Return);
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(499));
        assert!(actions.borrow().is_empty());
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: text.clone() });
        assert_eq!(*actions.borrow(), ["accept"]);

        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(501));
        ui.window()
            .dispatch_event(WindowEvent::KeyPressRepeated { text: text.clone() });
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(501));
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
        assert_eq!(*actions.borrow(), ["accept", "menu"]);

        let text = SharedString::from(Key::Return);
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        let alt = SharedString::from(Key::Alt);
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: alt.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(501));
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: alt });
        assert_eq!(*actions.borrow(), ["accept", "menu"]);
    }

    #[test]
    fn address_field_fits_both_window_sizes_and_accepts_input() {
        for (width, height) in [(760., 560.), (1280., 820.)] {
            let ui = window(width, height);
            let (mut launcher, _) = launcher();
            launcher.normalize_focus();
            launcher.command(Command::Accept);
            show(&ui, &mut launcher);
            let field = ElementHandle::find_by_accessible_label(&ui, "Адрес компьютера")
                .next()
                .expect("the add-computer sheet shows the address field");
            let position = field.absolute_position();
            let size = field.size();
            assert!(
                position.x >= 0. && position.x + size.width <= width,
                "address field clipped at {width}×{height}"
            );
            assert!(position.y + size.height <= height);
        }
    }

    #[test]
    fn english_selection_changes_visible_launcher_text() {
        let ui = window(1280., 820.);
        let (mut launcher, _) = launcher();
        launcher.edit_settings(|front| front.set_choice("language", 1));
        show(&ui, &mut launcher);
        assert!(
            ElementHandle::find_by_accessible_label(&ui, "Stream profiles")
                .next()
                .is_some()
        );
        assert!(
            ElementHandle::find_by_accessible_label(&ui, "Профили потока")
                .next()
                .is_none()
        );
    }

    /// A TV remote sends only arrows. Down must walk every control of the stream profile,
    /// including the bitrate slider, and Up must come back.
    #[test]
    fn arrows_walk_the_profile_form_past_the_bitrate_slider() {
        use std::{cell::RefCell, rc::Rc};
        // The size of a 1080p TV at density 2.
        let ui = window(960., 540.);
        let (mut launcher, _) = launcher();
        let mut models = Models::default();
        ui.set_rows(ModelRc::from(models.rows.clone()));
        launcher.touch(dirty::ALL);
        apply(&ui, &mut launcher, &mut models);
        launcher.go(Page::Profiles);
        apply(&ui, &mut launcher, &mut models);
        bind_focus_steps(&ui);
        let list = |items: &[&str]| {
            ModelRc::from(Rc::new(slint::VecModel::from(
                items
                    .iter()
                    .map(|item| SharedString::from(*item))
                    .collect::<Vec<_>>(),
            )))
        };
        let mut view = ui.get_stream();
        view.resolutions = list(&["1080p", "1440p", "4K"]);
        view.rates = list(&["60", "90", "120"]);
        view.codecs = list(&["H.264", "HEVC"]);
        view.audio_options = list(&["2.0", "5.1"]);
        view.bitrate = 0.5;
        ui.set_stream(view);
        let touched = Rc::new(RefCell::new(Vec::<String>::new()));
        let log = touched.clone();
        ui.on_set_choice(move |key, _| log.borrow_mut().push(key.to_string()));
        let log = touched.clone();
        ui.on_set_level(move |key, _| log.borrow_mut().push(key.to_string()));
        let log = touched.clone();
        ui.on_set_flag(move |key, _| log.borrow_mut().push(key.to_string()));
        // Right changes the focused control; toggles ignore it and stay out of the log.
        let poke = |ui: &AppWindow| press(ui, Key::RightArrow);
        let last = |touched: &Rc<RefCell<Vec<String>>>| touched.borrow().last().cloned();

        let mut seen = Vec::new();
        for _ in 0..8 {
            press(&ui, Key::DownArrow);
            let before = touched.borrow().len();
            poke(&ui);
            if touched.borrow().len() > before {
                seen.push(last(&touched).unwrap());
            }
        }
        assert_eq!(seen, ["resolution", "rate", "codec", "bitrate", "audio"]);

        let mut back = Vec::new();
        for _ in 0..8 {
            press(&ui, Key::UpArrow);
            let before = touched.borrow().len();
            poke(&ui);
            if touched.borrow().len() > before {
                back.push(last(&touched).unwrap());
            }
        }
        assert_eq!(back, ["audio", "bitrate", "codec", "rate", "resolution"]);
    }

    /// Page keys switch pages from a form as they do from the wall; an open sheet keeps them.
    #[test]
    fn page_keys_switch_pages_from_the_forms() {
        use std::{cell::RefCell, rc::Rc};
        let ui = window(1280., 820.);
        let (launcher, _) = launcher();
        let launcher = Rc::new(RefCell::new(launcher));
        let mut models = Models::default();
        ui.set_rows(ModelRc::from(models.rows.clone()));
        let shared = launcher.clone();
        ui.on_nav_key(move |key| shared.borrow_mut().nav_key(&key));
        let step = |key: Key, models: &mut Models| {
            press(&ui, key);
            apply(&ui, &mut launcher.borrow_mut(), models);
            launcher.borrow().page
        };
        launcher.borrow_mut().go(Page::Profiles);
        launcher.borrow_mut().touch(dirty::ALL);
        apply(&ui, &mut launcher.borrow_mut(), &mut models);

        assert_eq!(step(Key::PageDown, &mut models), Page::Settings);
        assert_eq!(step(Key::PageUp, &mut models), Page::Profiles);
        assert_eq!(step(Key::PageUp, &mut models), Page::Home);

        launcher.borrow_mut().go(Page::Settings);
        apply(&ui, &mut launcher.borrow_mut(), &mut models);
        let mut sheet = ui.get_sheet();
        sheet.visible = true;
        ui.set_sheet(sheet);
        press(&ui, Key::PageDown);
        assert_eq!(launcher.borrow().page, Page::Settings);
    }

    /// A segmented choice is as wide as its options, so its field and focus ring frame them.
    #[test]
    fn segmented_choice_spans_its_options() {
        use std::rc::Rc;
        let ui = window(1280., 820.);
        let (mut launcher, _) = launcher();
        launcher.go(Page::Profiles);
        show(&ui, &mut launcher);
        let mut view = ui.get_stream();
        view.rates = ModelRc::from(Rc::new(slint::VecModel::from(
            ["30", "60", "90", "120"].map(SharedString::from).to_vec(),
        )));
        ui.set_stream(view);
        let rate = ElementHandle::find_by_accessible_label(&ui, "Частота кадров")
            .find(|element| {
                element.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Combobox)
            })
            .expect("the frame rate choice");
        let width = rate.size().width;
        assert!(width >= 4. * 40., "segmented choice is {width}px wide");
    }

    #[test]
    fn wall_shows_each_tile_as_a_button() {
        let ui = window(1280., 820.);
        let (mut launcher, _) = launcher();
        launcher
            .hosts
            .saved
            .push(("Laptop".into(), "10.8.0.2:47989".into()));
        launcher.receive(Update::Statuses(Ok(vec![rustylight_app::HostStatus {
            name: "Laptop".into(),
            address: "10.8.0.2:47989".into(),
            info: None,
            error: Some("timeout".into()),
        }])));
        show(&ui, &mut launcher);
        let wake = ElementHandle::find_by_accessible_label(&ui, "Разбудить")
            .next()
            .expect("an unreachable saved computer offers Wake-on-LAN");
        assert_eq!(
            wake.accessible_role(),
            Some(i_slint_backend_testing::AccessibleRole::Button)
        );
    }
}
