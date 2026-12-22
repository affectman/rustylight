//! The stream menu: what the stream shortcuts do, as a list a controller or the arrow keys can
//! walk through. It is drawn by the panel over the stream, as text, so it costs the stream
//! nothing a notice does not already cost. While it is open nothing goes to the host.
//!
//! A keyboard opens it with Ctrl+Shift+Alt+O, a controller with Select and Start held together
//! for a second, as on Android: controllers have no key of their own for it, and Guide belongs
//! to Steam or the Xbox Game Bar on most PCs.
use crate::input::controls::MenuKey;
use sdl2::controller::Button;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// How long Select and Start are held before the menu opens.
const CHORD_HOLD: Duration = Duration::from_secs(1);

/// An entry of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Item {
    Resume,
    Metrics,
    Fullscreen,
    NextDisplay,
    Microphone,
    #[cfg(any(windows, target_os = "macos"))]
    Files,
    /// Alt+Tab pressed and released on the host.
    AltTab,
    /// The Windows key (Command on a Mac host) pressed and released on the host.
    SystemKey,
    Disconnect,
    /// Asks first: the game's unsaved progress may be lost.
    EndGame,
    /// Asks first: the way back may be a walk to the power button.
    Sleep,
    Exit,
}

/// What the menu shows now: the state each entry reads from.
#[derive(Clone, Debug, Default)]
pub(super) struct Context {
    pub metrics: bool,
    pub fullscreen: bool,
    /// The host monitor shown and the one after it, when the host lets the client switch.
    pub displays: Option<(String, String)>,
    /// Whether the microphone is on, when the host takes one.
    pub microphone: Option<bool>,
    pub files: bool,
    /// Leaving ends the game anyway (the launcher's setting).
    pub end_on_leave: bool,
    /// The host puts its computer to sleep when this client asks.
    pub sleep: bool,
}

/// What a key in the menu asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Stay,
    Close,
    Run(Item),
}

#[derive(Default)]
pub(super) struct Menu {
    open: bool,
    selected: usize,
    /// The entry whose question is open.
    confirming: Option<Item>,
    /// The entries as the menu last showed them: a key acts on what the user saw.
    shown: Vec<Item>,
}

impl Menu {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn open(&mut self) {
        *self = Self {
            open: true,
            ..Self::default()
        };
    }

    pub(super) fn close(&mut self) {
        *self = Self::default();
    }

    /// The entries for this state, in the order shown.
    fn items(context: &Context) -> Vec<Item> {
        let mut items = vec![Item::Resume, Item::Metrics, Item::Fullscreen];
        if context.displays.is_some() {
            items.push(Item::NextDisplay);
        }
        if context.microphone.is_some() {
            items.push(Item::Microphone);
        }
        #[cfg(any(windows, target_os = "macos"))]
        if context.files {
            items.push(Item::Files);
        }
        items.extend([
            Item::AltTab,
            Item::SystemKey,
            Item::Disconnect,
            Item::EndGame,
        ]);
        if context.sleep {
            items.push(Item::Sleep);
        }
        items.push(Item::Exit);
        items
    }

    /// The lines the confirmation offers: "cancel" first, so a hasty press changes nothing.
    const CONFIRMATION: [bool; 2] = [false, true];

    pub(super) fn key(&mut self, key: MenuKey) -> Choice {
        if !self.open {
            return Choice::Stay;
        }
        let count = if self.confirming.is_some() {
            Self::CONFIRMATION.len()
        } else {
            self.shown.len()
        };
        match key {
            MenuKey::Up if count > 0 => self.selected = (self.selected + count - 1) % count,
            MenuKey::Down if count > 0 => self.selected = (self.selected + 1) % count,
            MenuKey::Up | MenuKey::Down => {}
            MenuKey::Back if self.confirming.is_some() => self.back_to_list(),
            MenuKey::Back => return Choice::Close,
            MenuKey::Choose => match (self.confirming, self.shown.get(self.selected).copied()) {
                (Some(item), _) => {
                    if Self::CONFIRMATION[self.selected.min(1)] {
                        return Choice::Run(item);
                    }
                    self.back_to_list();
                }
                (None, Some(item @ (Item::EndGame | Item::Sleep))) => {
                    self.confirming = Some(item);
                    self.selected = 0;
                }
                (None, Some(Item::Resume)) => return Choice::Close,
                (None, Some(item)) => return Choice::Run(item),
                (None, None) => {}
            },
        }
        Choice::Stay
    }

    fn back_to_list(&mut self) {
        let asked = self.confirming.take();
        self.selected = self
            .shown
            .iter()
            .position(|item| Some(*item) == asked)
            .unwrap_or(0);
    }

    /// The menu's text for the panel, in the launcher's language. The entries shown are kept
    /// for the next key.
    pub(super) fn render(&mut self, context: &Context) -> String {
        self.shown = Self::items(context);
        let lines: Vec<String> = if let Some(item) = self.confirming {
            self.selected = self.selected.min(1);
            let (question, warning, confirm) = if item == Item::Sleep {
                (
                    "Усыпить компьютер?",
                    "Открытые программы останутся как есть.",
                    "Усыпить компьютер",
                )
            } else {
                (
                    "Завершить игру?",
                    "Несохранённый прогресс может быть потерян.",
                    "Завершить",
                )
            };
            let mut lines = vec![crate::tr(question), crate::tr(warning)];
            for (index, label) in ["Отмена", confirm].into_iter().enumerate() {
                lines.push(row(index == self.selected, &crate::tr(label)));
            }
            lines
        } else {
            self.selected = self.selected.min(self.shown.len().saturating_sub(1));
            let mut lines = vec![crate::tr("Меню трансляции")];
            for (index, item) in self.shown.iter().enumerate() {
                lines.push(row(index == self.selected, &label(*item, context)));
            }
            lines
        };
        let hint = crate::tr("↑ ↓ — выбор · Enter или A — выполнить · Esc или B — назад");
        format!("{}\n\n{hint}", lines.join("\n"))
    }
}

fn row(selected: bool, label: &str) -> String {
    format!("{} {label}", if selected { "▶" } else { " " })
}

/// An entry as the user reads it.
fn label(item: Item, context: &Context) -> String {
    let text = match item {
        Item::Resume => "Продолжить".to_owned(),
        Item::Metrics if context.metrics => "Скрыть метрики".to_owned(),
        Item::Metrics => "Показать метрики".to_owned(),
        Item::Fullscreen if context.fullscreen => "Выйти из полноэкранного режима".to_owned(),
        Item::Fullscreen => "Полный экран".to_owned(),
        Item::NextDisplay => match &context.displays {
            Some((current, next)) => format!("Экран хоста: {current} → {next}"),
            None => "Следующий экран хоста".to_owned(),
        },
        Item::Microphone if context.microphone == Some(true) => "Выключить микрофон".to_owned(),
        Item::Microphone => "Передавать микрофон на компьютер".to_owned(),
        #[cfg(any(windows, target_os = "macos"))]
        Item::Files => "Передача файлов".to_owned(),
        Item::AltTab => "Нажать Alt+Tab на компьютере".to_owned(),
        Item::SystemKey => "Нажать клавишу Win на компьютере".to_owned(),
        Item::Disconnect if context.end_on_leave => "Отключиться и завершить".to_owned(),
        Item::Disconnect => "Отключиться".to_owned(),
        Item::EndGame => "Завершить игру".to_owned(),
        Item::Sleep => "Усыпить компьютер".to_owned(),
        Item::Exit => "Отключиться и закрыть Rustylight".to_owned(),
    };
    crate::tr(&text)
}

/// The keys an entry presses on the host: Windows virtual keys, down then up in this order.
pub(super) fn keys(item: Item) -> &'static [(u16, bool)] {
    const ALT: u16 = 0xa4;
    const TAB: u16 = 0x09;
    const WIN: u16 = 0x5b;
    match item {
        Item::AltTab => &[(ALT, true), (TAB, true), (TAB, false), (ALT, false)],
        Item::SystemKey => &[(WIN, true), (WIN, false)],
        _ => &[],
    }
}

/// Select and Start held together on one controller, for the menu.
#[derive(Default)]
pub(super) struct Chord {
    /// Per controller: Select held, Start held.
    held: HashMap<u32, (bool, bool)>,
    /// When both came down together, until the menu opens or a button comes up.
    since: Option<Instant>,
}

impl Chord {
    pub(super) fn button(&mut self, controller: u32, button: Button, down: bool, now: Instant) {
        let entry = self.held.entry(controller).or_default();
        match button {
            Button::Back => entry.0 = down,
            Button::Start => entry.1 = down,
            _ => return,
        }
        let both = self.held.values().any(|&(select, start)| select && start);
        if !both {
            self.since = None;
        } else if self.since.is_none() && down {
            self.since = Some(now);
        }
    }

    pub(super) fn removed(&mut self, controller: u32) {
        self.held.remove(&controller);
        if !self.held.values().any(|&(select, start)| select && start) {
            self.since = None;
        }
    }

    /// Once per hold: the chord has been held long enough.
    pub(super) fn due(&mut self, now: Instant) -> bool {
        if self
            .since
            .is_some_and(|since| now.duration_since(since) >= CHORD_HOLD)
        {
            // Fires again only after a button comes up and the chord is pressed anew.
            self.since = None;
            self.held
                .values_mut()
                .for_each(|held| *held = (false, false));
            return true;
        }
        false
    }

    /// Whether the chord is being held. The session loop needs no extra wakeup for it: its
    /// passes come at least every 16 ms.
    #[cfg(test)]
    fn pending(&self) -> bool {
        self.since.is_some()
    }
}

/// The left stick as arrow keys: one step per push past the middle.
#[derive(Default)]
pub(super) struct Stick {
    pushed: bool,
}

impl Stick {
    const PUSH: i16 = 20_000;
    const BACK: i16 = 8_000;

    /// The step a vertical position of the stick makes (SDL: negative is up).
    pub(super) fn vertical(&mut self, value: i16) -> Option<MenuKey> {
        if self.pushed {
            self.pushed = value.unsigned_abs() > Self::BACK.unsigned_abs();
            return None;
        }
        let key = if value <= -Self::PUSH {
            MenuKey::Up
        } else if value >= Self::PUSH {
            MenuKey::Down
        } else {
            return None;
        };
        self.pushed = true;
        Some(key)
    }
}

/// A controller button in the menu.
pub(super) fn button_key(button: Button) -> Option<MenuKey> {
    Some(match button {
        Button::DPadUp => MenuKey::Up,
        Button::DPadDown => MenuKey::Down,
        Button::A => MenuKey::Choose,
        Button::B => MenuKey::Back,
        // Start and Select are the chord: held again, they close the menu.
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> Context {
        Context::default()
    }

    fn opened() -> Menu {
        let mut menu = Menu::default();
        menu.open();
        menu.render(&context());
        menu
    }

    fn select(menu: &mut Menu, item: Item) {
        while menu.shown[menu.selected] != item {
            menu.key(MenuKey::Down);
        }
    }

    #[test]
    fn a_closed_menu_takes_no_keys() {
        let mut menu = Menu::default();
        assert_eq!(menu.key(MenuKey::Choose), Choice::Stay);
        assert!(!menu.is_open());
    }

    #[test]
    fn the_list_wraps_and_resume_or_back_close_it() {
        let mut menu = opened();
        assert_eq!(menu.shown[0], Item::Resume);
        menu.key(MenuKey::Up);
        assert_eq!(menu.shown[menu.selected], Item::Exit);
        menu.key(MenuKey::Down);
        assert_eq!(menu.key(MenuKey::Choose), Choice::Close);
        assert_eq!(menu.key(MenuKey::Back), Choice::Close);
    }

    #[test]
    fn ending_the_game_asks_first_and_cancel_is_the_default() {
        let mut menu = opened();
        select(&mut menu, Item::EndGame);
        assert_eq!(menu.key(MenuKey::Choose), Choice::Stay);
        assert!(menu.render(&context()).contains("Несохранённый прогресс"));
        // A hasty second press cancels and goes back to the entry.
        assert_eq!(menu.key(MenuKey::Choose), Choice::Stay);
        assert_eq!(menu.shown[menu.selected], Item::EndGame);
        // Down to "end", then it runs.
        menu.key(MenuKey::Choose);
        menu.key(MenuKey::Down);
        assert_eq!(menu.key(MenuKey::Choose), Choice::Run(Item::EndGame));
        // Back from the question returns to the list instead of closing the menu.
        let mut menu = opened();
        select(&mut menu, Item::EndGame);
        menu.key(MenuKey::Choose);
        assert_eq!(menu.key(MenuKey::Back), Choice::Stay);
        assert!(menu.render(&context()).contains("Меню трансляции"));
    }

    #[test]
    fn the_sleep_asks_its_own_question_and_cancel_is_the_default() {
        let offered = Context {
            sleep: true,
            ..context()
        };
        let mut menu = opened();
        menu.render(&offered);
        select(&mut menu, Item::Sleep);
        assert_eq!(menu.key(MenuKey::Choose), Choice::Stay);
        let question = menu.render(&offered);
        assert!(question.contains("Усыпить компьютер?"));
        assert!(!question.contains("Несохранённый прогресс"));
        assert_eq!(menu.key(MenuKey::Choose), Choice::Stay);
        assert_eq!(menu.shown[menu.selected], Item::Sleep);
        menu.key(MenuKey::Choose);
        menu.key(MenuKey::Down);
        assert_eq!(menu.key(MenuKey::Choose), Choice::Run(Item::Sleep));
    }

    #[test]
    fn entries_follow_what_the_host_allows() {
        let plain = Menu::items(&context());
        assert!(!plain.contains(&Item::Sleep));
        assert!(!plain.contains(&Item::NextDisplay));
        assert!(!plain.contains(&Item::Microphone));
        let rich = Menu::items(&Context {
            displays: Some(("1".into(), "2".into())),
            microphone: Some(false),
            files: true,
            ..context()
        });
        assert!(rich.contains(&Item::NextDisplay));
        assert!(rich.contains(&Item::Microphone));
        #[cfg(any(windows, target_os = "macos"))]
        assert!(rich.contains(&Item::Files));
    }

    #[test]
    fn labels_say_what_the_entry_will_do_now() {
        let on = Context {
            metrics: true,
            fullscreen: true,
            microphone: Some(true),
            end_on_leave: true,
            displays: Some(("DELL".into(), "LG".into())),
            ..context()
        };
        assert_eq!(label(Item::Metrics, &on), "Скрыть метрики");
        assert_eq!(
            label(Item::Fullscreen, &on),
            "Выйти из полноэкранного режима"
        );
        assert_eq!(label(Item::Microphone, &on), "Выключить микрофон");
        assert_eq!(label(Item::Disconnect, &on), "Отключиться и завершить");
        assert_eq!(label(Item::NextDisplay, &on), "Экран хоста: DELL → LG");
        assert_eq!(label(Item::Metrics, &context()), "Показать метрики");
    }

    #[test]
    fn host_keys_are_released_in_reverse_order() {
        assert_eq!(
            keys(Item::AltTab),
            [(0xa4, true), (0x09, true), (0x09, false), (0xa4, false)]
        );
        assert_eq!(keys(Item::SystemKey), [(0x5b, true), (0x5b, false)]);
        assert!(keys(Item::Resume).is_empty());
    }

    #[test]
    fn select_and_start_open_the_menu_after_a_second_once_per_hold() {
        let start = Instant::now();
        let mut chord = Chord::default();
        chord.button(1, Button::Back, true, start);
        assert!(!chord.pending());
        chord.button(1, Button::Start, true, start);
        assert!(!chord.due(start + Duration::from_millis(900)));
        assert!(chord.due(start + CHORD_HOLD));
        assert!(!chord.due(start + Duration::from_secs(5)));
        // Released early: nothing.
        chord.button(1, Button::Back, true, start);
        chord.button(1, Button::Start, true, start);
        chord.button(1, Button::Start, false, start);
        assert!(!chord.due(start + Duration::from_secs(2)));
        // Select on one controller and Start on another are no chord.
        chord.button(1, Button::Back, true, start);
        chord.button(2, Button::Start, true, start);
        assert!(!chord.pending());
        // A controller unplugged in the middle of the chord.
        chord.button(1, Button::Start, true, start);
        assert!(chord.pending());
        chord.removed(1);
        assert!(!chord.pending());
    }

    #[test]
    fn the_stick_steps_once_per_push() {
        let mut stick = Stick::default();
        assert_eq!(stick.vertical(-30_000), Some(MenuKey::Up));
        assert_eq!(stick.vertical(-32_000), None);
        assert_eq!(stick.vertical(-10_000), None);
        assert_eq!(stick.vertical(0), None);
        assert_eq!(stick.vertical(25_000), Some(MenuKey::Down));
        assert_eq!(stick.vertical(5_000), None);
        assert_eq!(stick.vertical(25_000), Some(MenuKey::Down));
    }
}
