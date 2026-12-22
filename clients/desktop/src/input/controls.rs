use crate::{
    config::settings::{Display, KeyboardGrab, Playback, Pointer},
    input::{
        keyboard::{KeyEvent, Keyboard, Shortcut, VideoArea, short},
        pointer::{HostPointer, Look},
    },
};
use anyhow::{Result, ensure};
use rustylight_app::{Client, HostCursor, Input, Profile, extensions};
use sdl2::{
    VideoSubsystem,
    event::{Event, WindowEvent},
    keyboard::Scancode,
    mouse::{MouseButton, MouseWheelDirection},
    video::{FullscreenType, Window},
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalAction {
    Continue,
    Disconnect,
    Exit,
    Metrics,
    FocusLost,
    FocusGained,
    /// Rustyshine: capture the next host monitor.
    NextDisplay,
    /// Rustyshine: start or stop sending the microphone.
    Microphone,
    /// Show or hide the list of stream shortcuts.
    Help,
    /// Open or close the stream menu.
    Menu,
    /// Leave and end the game on the host (the menu asked first).
    EndGame,
    /// Leave and put the host computer to sleep (the menu asked first).
    Sleep,
    #[cfg(any(windows, target_os = "macos"))]
    BinaryClipboard,
}

/// A key of the stream menu, from the keyboard or a controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKey {
    Up,
    Down,
    Choose,
    Back,
}

/// What a keyboard or window event does while the stream menu is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuInput {
    Nothing,
    Key(MenuKey),
    /// A shortcut or the window's own event, as outside the menu.
    Action(LocalAction),
}

/// The menu's keys on a keyboard.
fn menu_key(key: Scancode) -> Option<MenuKey> {
    Some(match key {
        Scancode::Up => MenuKey::Up,
        Scancode::Down => MenuKey::Down,
        Scancode::Return | Scancode::KpEnter | Scancode::Space => MenuKey::Choose,
        Scancode::Escape | Scancode::Backspace => MenuKey::Back,
        _ => return None,
    })
}

pub struct Controls {
    settings: Playback,
    focused: bool,
    suspended: bool,
    pointer_lock: bool,
    /// The local cursor is wanted over the window (Ctrl+Alt+Shift+C hides it).
    cursor: bool,
    /// The host's pointer, drawn here as the window's cursor in the desktop pointer mode.
    host_pointer: HostPointer,
    /// SDL's relative mouse mode is on.
    relative: bool,
    keyboard: Keyboard,
    held_buttons: u8,
    touches: BTreeMap<(i64, i64), u32>,
    profile: Profile,
    /// Tests only: a scripted user plays the window, which counts as focused whatever the
    /// system says and leaves the machine's pointer and keyboard alone.
    pinned: bool,
    /// When SDL last refused to follow the window between its Space and the desktop. The next
    /// try waits a little: each one releases the pointer, and the loop passes many times a
    /// second.
    #[cfg(target_os = "macos")]
    space_refused: Option<std::time::Instant>,
}

impl Controls {
    pub fn new(settings: Playback, profile: Profile) -> Self {
        #[cfg(target_os = "macos")]
        super::pointer::motion::install();
        Self {
            settings,
            profile,
            focused: false,
            suspended: false,
            pointer_lock: false,
            cursor: true,
            host_pointer: HostPointer::default(),
            relative: false,
            keyboard: Keyboard::default(),
            held_buttons: 0,
            touches: BTreeMap::new(),
            pinned: false,
            #[cfg(target_os = "macos")]
            space_refused: None,
        }
    }

    /// Tests only: the window counts as focused for the rest of the session, and nothing grabs
    /// or hides the pointer of the machine the test runs on.
    pub fn pin_focus(&mut self) {
        self.pinned = true;
        self.focused = true;
    }

    /// Tests only: the pointer mode a script asks for.
    pub fn set_pointer(&mut self, pointer: Pointer) {
        self.settings.pointer = pointer;
    }

    pub fn is_focused(&self) -> bool {
        self.focused
    }

    pub fn sync(&mut self, window: &mut Window) -> Result<()> {
        if self.pinned {
            return Ok(());
        }
        self.focused = window.has_input_focus();
        self.update_grab(window)
    }

    /// The focus event SDL owes when the window's focus differs from what was handled. Focus
    /// arrives as events, and one that is lost (read by another loop, or by a modal dialog)
    /// would leave every key, button and controller ignored for the rest of the session: on a
    /// Mac the window becomes key only while events are pumped. Feed the result to
    /// [`Self::handle`] once per pass of the session loop.
    pub fn focus_event(&self, window: &Window) -> Option<Event> {
        if self.pinned {
            return None;
        }
        focus_change(self.focused, window.has_input_focus()).map(|win_event| Event::Window {
            timestamp: 0,
            window_id: window.id(),
            win_event,
        })
    }

    /// Why input does not reach the host right now, for the metrics panel.
    pub fn input_note(&self) -> Option<&'static str> {
        if !self.focused {
            Some("Ввод не передаётся: окно трансляции не в фокусе.")
        } else if self.suspended {
            Some("Ввод не передаётся: мышь и клавиатура отпущены.")
        } else {
            None
        }
    }

    fn video_area(&self, window: &Window) -> Option<VideoArea> {
        VideoArea::new(
            window.size(),
            (self.profile.width, self.profile.height),
            self.settings.scaling,
        )
    }

    fn update_grab(&mut self, window: &mut Window) -> Result<()> {
        self.set_grab(window, self.captured())
    }

    /// Input goes to the host.
    fn captured(&self) -> bool {
        self.focused && !self.suspended
    }

    /// This client draws the host's pointer as the window's cursor: the desktop pointer
    /// mode, with input going to the host and a host that sends its shape.
    fn client_draws(&self, captured: bool) -> bool {
        captured
            && self.settings.pointer == Pointer::Desktop
            && self.cursor
            && self.host_pointer.available()
    }

    /// The window's cursor. Without the host's shape the system cursor shows as before: over
    /// the picture's pointer in the desktop mode, hidden by SDL's relative mode in the game one.
    fn look(&self, captured: bool) -> Look {
        if self.client_draws(captured) {
            self.host_pointer.look()
        } else {
            Look::System(!captured || self.cursor)
        }
    }

    /// Window units per pixel of the stream, for the size of the host's pointer.
    fn pointer_scale(&self, window: &Window) -> f32 {
        self.video_area(window).map_or(1.0, |area| {
            f32::from(area.width) / self.profile.width as f32
        })
    }

    fn set_grab(&mut self, window: &mut Window, captured: bool) -> Result<()> {
        if self.pinned {
            return Ok(());
        }
        let fullscreen = window.fullscreen_state() != FullscreenType::Off;
        let keyboard_grabbed = captured
            && match self.settings.keyboard_grab {
                KeyboardGrab::Off => false,
                KeyboardGrab::Fullscreen => fullscreen,
                KeyboardGrab::Always => true,
            };
        let mouse = window.subsystem().sdl().mouse();
        let relative = captured && self.settings.pointer == Pointer::Game;
        mouse.set_relative_mouse_mode(relative);
        #[cfg(target_os = "macos")]
        if relative != self.relative {
            super::pointer::motion::enable(relative);
        }
        self.relative = relative;
        let (look, scale) = (self.look(captured), self.pointer_scale(window));
        self.host_pointer.apply(&mouse, look, scale);
        window.set_keyboard_grab(keyboard_grabbed);
        let rect = (captured && self.pointer_lock && self.settings.pointer == Pointer::Desktop)
            .then(|| self.video_area(window))
            .flatten()
            .map(|area| {
                sdl2::rect::Rect::new(area.x, area.y, area.width as u32, area.height as u32)
            });
        window.set_mouse_rect(rect).map_err(anyhow::Error::msg)
    }

    pub fn release(&mut self, client: &Client) -> Result<()> {
        self.keyboard.reset();
        self.held_buttons = 0;
        if !self.touches.is_empty() {
            self.touches.clear();
            client.send(touch(7, 0, 0.0, 0.0, 0.0))?;
        }
        client.send(Input::ReleaseKeysAndButtons)
    }

    pub fn connection_lost(&mut self) {
        self.keyboard.reset();
        self.held_buttons = 0;
        self.touches.clear();
        self.host_pointer.reset();
    }

    /// The host's pointer changed.
    pub fn host_cursor(&mut self, cursor: HostCursor) {
        self.host_pointer.update(cursor);
    }

    /// Once per pass of the session loop: tells the host who draws the pointer, shows the
    /// window's cursor for the latest state, and on a Mac sends the relative motion that only
    /// added up to whole points since the last event.
    pub fn sync_pointer(&mut self, client: &Client, window: &Window) -> Result<()> {
        let Some(stream) = client.stream() else {
            return Ok(());
        };
        self.host_pointer
            .negotiate(stream.extensions() & extensions::CLIENT_CURSOR != 0);
        let captured = self.captured();
        if self.host_pointer.available() {
            let client_draws = self.client_draws(captured);
            self.host_pointer.tell(stream, client_draws);
        }
        if !self.pinned {
            let mouse = window.subsystem().sdl().mouse();
            let (look, scale) = (self.look(captured), self.pointer_scale(window));
            self.host_pointer.apply(&mouse, look, scale);
        }
        #[cfg(target_os = "macos")]
        self.send_relative_motion(client)?;
        Ok(())
    }

    /// The motion macOS reported in fractions, as the whole points it adds up to.
    #[cfg(target_os = "macos")]
    fn send_relative_motion(&self, client: &Client) -> Result<()> {
        if !self.relative {
            return Ok(());
        }
        let (dx, dy) = super::pointer::motion::take();
        if (dx != 0 || dy != 0) && self.captured() {
            client.send(Input::MouseMove {
                i: short(dx),
                j: short(dy),
            })?;
        }
        Ok(())
    }

    /// While the connection is recovered: the pointer and keyboard are free, and nothing goes to
    /// the host.
    pub fn release_grab(&mut self, window: &mut Window) -> Result<()> {
        self.set_grab(window, false)
    }

    /// Events during recovery. Only local shortcuts work: disconnect, leave, fullscreen and the
    /// metrics panel; everything else waits for the stream to come back.
    pub fn handle_offline(
        &mut self,
        event: Event,
        window: &mut Window,
    ) -> Result<Option<LocalAction>> {
        match event {
            Event::Quit { .. }
            | Event::Window {
                win_event: WindowEvent::Close,
                ..
            } => Ok(Some(LocalAction::Disconnect)),
            Event::Window {
                win_event: WindowEvent::FocusLost,
                ..
            } => {
                self.focused = self.pinned;
                Ok(None)
            }
            Event::Window {
                win_event: WindowEvent::FocusGained,
                ..
            } => {
                self.focused = true;
                Ok(None)
            }
            Event::KeyDown {
                scancode: Some(key),
                keymod,
                repeat,
                ..
            }
            | Event::KeyUp {
                scancode: Some(key),
                keymod,
                repeat,
                ..
            } if self.focused => {
                let down = matches!(event, Event::KeyDown { .. });
                let KeyEvent::Local(shortcut) = self.keyboard.update(key, keymod, down, repeat)
                else {
                    return Ok(None);
                };
                Ok(match shortcut {
                    Shortcut::Disconnect => Some(LocalAction::Disconnect),
                    Shortcut::Exit => Some(LocalAction::Exit),
                    Shortcut::Metrics => Some(LocalAction::Metrics),
                    Shortcut::Help => Some(LocalAction::Help),
                    Shortcut::Fullscreen => {
                        self.toggle_fullscreen(window)?;
                        self.set_grab(window, false)?;
                        None
                    }
                    Shortcut::Minimize => {
                        self.minimize(window)?;
                        None
                    }
                    _ => None,
                })
            }
            _ => Ok(None),
        }
    }

    fn toggle_fullscreen(&mut self, window: &mut Window) -> Result<()> {
        // The direction is read from SDL's flag: it has to be where the window is.
        #[cfg(target_os = "macos")]
        {
            eprintln!(
                "Fullscreen shortcut: SDL has {:?}, the window mode is {:?}",
                window.fullscreen_state(),
                self.settings.display
            );
            self.follow_space(window)?;
        }
        let mode = if window.fullscreen_state() == FullscreenType::Off {
            match self.settings.display {
                Display::Fullscreen => FullscreenType::True,
                // In the Space mode SDL asks macOS for the window's own Space.
                _ => FullscreenType::Desktop,
            }
        } else {
            FullscreenType::Off
        };
        self.set_fullscreen(window, mode)
    }

    fn set_fullscreen(&mut self, window: &mut Window, mode: FullscreenType) -> Result<()> {
        #[cfg(target_os = "macos")]
        self.set_grab(window, false)?;
        #[cfg(target_os = "macos")]
        let (asked, before) = (
            std::time::Instant::now(),
            crate::media::video::window_state(window),
        );
        // A window on its way between its Space and the desktop gets no new frames, as at the
        // start of a stream, when it enters the Space before the first one. Moonlight closes
        // its renderer for this move; here the frames only wait.
        #[cfg(target_os = "macos")]
        let held = self.settings.display == Display::Space;
        #[cfg(target_os = "macos")]
        if held {
            crate::media::video::hold_frames(true);
        }
        let changed = window.set_fullscreen(mode).map_err(anyhow::Error::msg);
        // On a Mac the grab follows the new window state even if the switch failed.
        #[cfg(target_os = "macos")]
        {
            if held {
                crate::media::video::hold_frames(false);
            }
            eprintln!(
                "Fullscreen {mode:?} asked of SDL: {} after {} ms, SDL now has {:?}\n  before: {before}\n  after: {}",
                match &changed {
                    Ok(()) => "done".to_owned(),
                    Err(error) => format!("refused ({error})"),
                },
                asked.elapsed().as_millis(),
                window.fullscreen_state(),
                crate::media::video::window_state(window),
            );
            let synced = self.sync(window);
            changed?;
            synced
        }
        #[cfg(not(target_os = "macos"))]
        changed
    }

    /// In the Space mode macOS can move the window into its Space, or out of it, without SDL:
    /// the window's green button, the Window menu, Mission Control. SDL's listener follows the
    /// window but leaves SDL's fullscreen flag as it was, and the flag is what the shortcut,
    /// the keyboard grab and SDL itself go by: SDL hides the menu bar again when the window
    /// gets the keys back only if the flag says fullscreen. A flag left behind kept the menu
    /// and the title bar over the stream after a visit to another window.
    ///
    /// This brings the flag to where the window is. SDL finds the window already there, so it
    /// starts nothing and only waits for the system's animation to end. Call it once per pass
    /// of the session loop.
    #[cfg(target_os = "macos")]
    pub fn follow_space(&mut self, window: &mut Window) -> Result<()> {
        if self.pinned || self.settings.display != Display::Space {
            return Ok(());
        }
        let in_space = crate::media::video::in_fullscreen_space(window)?;
        let Some(mode) = space_flag(window.fullscreen_state(), in_space) else {
            self.space_refused = None;
            return Ok(());
        };
        if self
            .space_refused
            .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(1))
        {
            return Ok(());
        }
        eprintln!(
            "macOS moved the window {} its Space: SDL's fullscreen flag follows",
            if in_space { "into" } else { "out of" }
        );
        let followed = self.set_fullscreen(window, mode);
        self.space_refused = followed.is_err().then(std::time::Instant::now);
        followed?;
        if in_space {
            crate::media::video::hide_space_menu(window)?;
        }
        Ok(())
    }

    fn minimize(&mut self, window: &mut Window) -> Result<()> {
        // macOS does not minimise a window in a Space of its own: it leaves the Space first.
        #[cfg(target_os = "macos")]
        if self.settings.display == Display::Space
            && window.fullscreen_state() != FullscreenType::Off
        {
            self.set_fullscreen(window, FullscreenType::Off)?;
        }
        window.minimize();
        Ok(())
    }

    pub fn handle(
        &mut self,
        event: Event,
        client: &Client,
        window: &mut Window,
    ) -> Result<LocalAction> {
        match event {
            Event::Quit { .. }
            | Event::Window {
                win_event: WindowEvent::Close,
                ..
            } => return Ok(LocalAction::Disconnect),
            Event::Window { win_event, .. } => return self.window_event(win_event, client, window),
            Event::KeyDown {
                scancode: Some(key),
                keymod,
                repeat,
                ..
            }
            | Event::KeyUp {
                scancode: Some(key),
                keymod,
                repeat,
                ..
            } if self.focused => {
                let down = matches!(event, Event::KeyDown { .. });
                match self.keyboard.update(key, keymod, down, repeat) {
                    KeyEvent::Local(action) => return self.shortcut(action, client, window),
                    KeyEvent::Remote(input) if !self.suspended => client.send(input)?,
                    _ => {}
                }
            }
            Event::MouseButtonDown { .. } if self.focused && self.suspended => {
                self.suspended = false;
                self.keyboard.reset();
                self.update_grab(window)?;
            }
            Event::MouseMotion {
                which,
                x,
                y,
                xrel,
                yrel,
                ..
            } if self.pointer_event(client, which) => {
                self.mouse_motion(client, window, (x, y), (xrel, yrel))?
            }
            Event::MouseButtonDown {
                which,
                mouse_btn,
                x,
                y,
                ..
            }
            | Event::MouseButtonUp {
                which,
                mouse_btn,
                x,
                y,
                ..
            } if self.pointer_event(client, which) => {
                let down = matches!(event, Event::MouseButtonDown { .. });
                self.mouse_button(client, window, mouse_btn, down, (x, y))?;
            }
            Event::MouseWheel {
                which,
                precise_x,
                precise_y,
                direction,
                mouse_x,
                mouse_y,
                ..
            } if self.pointer_event(client, which) => self.mouse_wheel(
                client,
                window,
                (precise_x, precise_y),
                direction,
                (mouse_x, mouse_y),
            )?,
            Event::FingerDown {
                touch_id,
                finger_id,
                x,
                y,
                pressure,
                ..
            }
            | Event::FingerMotion {
                touch_id,
                finger_id,
                x,
                y,
                pressure,
                ..
            }
            | Event::FingerUp {
                touch_id,
                finger_id,
                x,
                y,
                pressure,
                ..
            } if self.focused && !self.suspended && client.supports_touch_input() => {
                let action = match event {
                    Event::FingerDown { .. } => 1,
                    Event::FingerUp { .. } => 2,
                    _ => 3,
                };
                self.finger(
                    client,
                    window,
                    action,
                    (touch_id, finger_id),
                    (x, y),
                    pressure,
                )?;
            }
            _ => {}
        }
        Ok(LocalAction::Continue)
    }

    /// Keyboard and window events while the stream menu is open. The arrows, Enter and Escape
    /// move through the menu and never reach the host, not even their release after the menu
    /// closed; shortcuts and the window's own events work as outside it. The pointer, wheel and
    /// touch are ignored.
    pub fn handle_in_menu(
        &mut self,
        event: Event,
        client: &Client,
        window: &mut Window,
    ) -> Result<MenuInput> {
        match event {
            Event::Quit { .. }
            | Event::Window {
                win_event: WindowEvent::Close,
                ..
            } => Ok(MenuInput::Action(LocalAction::Disconnect)),
            Event::Window { win_event, .. } => Ok(MenuInput::Action(
                self.window_event(win_event, client, window)?,
            )),
            // Held, the arrows step through the list.
            Event::KeyDown {
                scancode: Some(key),
                repeat: true,
                ..
            } if self.focused => Ok(menu_key(key)
                .filter(|key| matches!(key, MenuKey::Up | MenuKey::Down))
                .map_or(MenuInput::Nothing, MenuInput::Key)),
            Event::KeyDown {
                scancode: Some(key),
                keymod,
                ..
            } if self.focused => match self.keyboard.update(key, keymod, true, false) {
                KeyEvent::Local(shortcut) => {
                    Ok(MenuInput::Action(self.shortcut(shortcut, client, window)?))
                }
                KeyEvent::Remote(_) => {
                    self.keyboard.keep_local(key);
                    Ok(menu_key(key).map_or(MenuInput::Nothing, MenuInput::Key))
                }
                KeyEvent::Ignore => Ok(MenuInput::Nothing),
            },
            Event::KeyUp {
                scancode: Some(key),
                keymod,
                ..
            } => {
                // Keys held before the menu opened were released on the host when it opened.
                let _ = self.keyboard.update(key, keymod, false, false);
                Ok(MenuInput::Nothing)
            }
            _ => Ok(MenuInput::Nothing),
        }
    }

    /// A shortcut the stream menu runs (fullscreen), as if its keys were pressed.
    pub fn run_shortcut(
        &mut self,
        shortcut: Shortcut,
        client: &Client,
        window: &mut Window,
    ) -> Result<LocalAction> {
        self.shortcut(shortcut, client, window)
    }

    fn window_event(
        &mut self,
        event: WindowEvent,
        client: &Client,
        window: &mut Window,
    ) -> Result<LocalAction> {
        match event {
            // A focus event for the state already handled (after `focus_event` made up for a
            // lost one) changes nothing and releases nothing twice.
            WindowEvent::FocusLost if self.focused && !self.pinned => {
                eprintln!("Input focus lost");
                self.focused = false;
                self.update_grab(window)?;
                self.release(client)?;
                Ok(LocalAction::FocusLost)
            }
            WindowEvent::FocusGained if !self.focused => {
                eprintln!("Input focus gained");
                self.focused = true;
                self.update_grab(window)?;
                Ok(LocalAction::FocusGained)
            }
            WindowEvent::SizeChanged(..) if self.pointer_lock => {
                self.update_grab(window)?;
                Ok(LocalAction::Continue)
            }
            _ => Ok(LocalAction::Continue),
        }
    }

    fn mouse_motion(
        &self,
        client: &Client,
        window: &Window,
        (x, y): (i32, i32),
        (xrel, yrel): (i32, i32),
    ) -> Result<()> {
        // SDL on a Mac drops the fractions of each delta; the native sum keeps them. A scripted
        // user (relative mode stays off) still moves by SDL's numbers.
        #[cfg(target_os = "macos")]
        if self.settings.pointer == Pointer::Game && self.relative {
            return self.send_relative_motion(client);
        }
        let input = match self.settings.pointer {
            Pointer::Game if xrel != 0 || yrel != 0 => Some(Input::MouseMove {
                i: short(xrel),
                j: short(yrel),
            }),
            Pointer::Game => None,
            Pointer::Desktop => self
                .video_area(window)
                .and_then(|area| area.absolute(x, y, self.held_buttons != 0)),
        };
        if let Some(input) = input {
            client.send(input)?;
        }
        Ok(())
    }

    fn mouse_button(
        &mut self,
        client: &Client,
        window: &Window,
        mouse_btn: MouseButton,
        down: bool,
        (x, y): (i32, i32),
    ) -> Result<()> {
        let button = if self.settings.swap_mouse_buttons {
            match mouse_btn {
                MouseButton::Left => MouseButton::Right,
                MouseButton::Right => MouseButton::Left,
                other => other,
            }
        } else {
            mouse_btn
        };
        if let Some(button) = crate::input::keyboard::mouse(button) {
            let mask = 1 << (button - 1);
            let was_down = self.held_buttons & mask != 0;
            if down != was_down {
                if self.settings.pointer == Pointer::Desktop {
                    if let Some(position) = self
                        .video_area(window)
                        .and_then(|area| area.absolute(x, y, !down))
                    {
                        client.send(position)?;
                    } else if down {
                        return Ok(());
                    }
                }
                self.held_buttons ^= mask;
                client.send(Input::MouseButton { button, down })?;
            }
        }
        Ok(())
    }

    fn mouse_wheel(
        &self,
        client: &Client,
        window: &Window,
        (precise_x, precise_y): (f32, f32),
        direction: MouseWheelDirection,
        (mouse_x, mouse_y): (i32, i32),
    ) -> Result<()> {
        if self.settings.pointer == Pointer::Desktop {
            let Some(position) = self
                .video_area(window)
                .and_then(|area| area.absolute(mouse_x, mouse_y, false))
            else {
                return Ok(());
            };
            client.send(position)?;
        }
        let sign = if (direction == MouseWheelDirection::Flipped) ^ self.settings.reverse_scroll {
            -1.0
        } else {
            1.0
        };
        let units = |movement| ((sign * 120.0_f32) * movement) as i16;
        let vertical = units(precise_y);
        let horizontal = units(precise_x);
        if vertical != 0 {
            client.send(Input::Scroll(vertical))?;
        }
        if horizontal != 0 {
            client.send(Input::ScrollHorizontal(horizontal))?;
        }
        Ok(())
    }

    /// A finger on a touch screen: `action` is 1 for down, 2 for up and 3 for motion.
    fn finger(
        &mut self,
        client: &Client,
        window: &Window,
        action: u8,
        id: (i64, i64),
        (x, y): (f32, f32),
        pressure: f32,
    ) -> Result<()> {
        let (width, height) = window.size();
        let position = self.video_area(window).and_then(|area| {
            area.position(
                (width as f32 * x) as i32,
                (height as f32 * y) as i32,
                action != 1,
            )
        });
        if let Some((x, y, width, height)) = position {
            let slot = self.touches.get(&id).copied().or_else(|| {
                (action == 1)
                    .then(|| {
                        (0..10).find(|slot| !self.touches.values().any(|existing| existing == slot))
                    })
                    .flatten()
            });
            if let Some(slot) = slot {
                match action {
                    1 => {
                        self.touches.insert(id, slot);
                    }
                    2 => {
                        self.touches.remove(&id);
                    }
                    _ => {}
                }
                client.send(touch(
                    action,
                    slot,
                    f32::from(x) / f32::from(width - 1),
                    f32::from(y) / f32::from(height - 1),
                    pressure.clamp(0.0, 1.0),
                ))?;
            }
        }
        Ok(())
    }

    fn pointer_event(&self, client: &Client, device: u32) -> bool {
        self.focused && !self.suspended && (device != u32::MAX || !client.supports_touch_input())
    }

    fn shortcut(
        &mut self,
        shortcut: Shortcut,
        client: &Client,
        window: &mut Window,
    ) -> Result<LocalAction> {
        self.release(client)?;
        match shortcut {
            Shortcut::Disconnect => return Ok(LocalAction::Disconnect),
            Shortcut::Exit => return Ok(LocalAction::Exit),
            Shortcut::Metrics => return Ok(LocalAction::Metrics),
            Shortcut::NextDisplay => return Ok(LocalAction::NextDisplay),
            Shortcut::Microphone => return Ok(LocalAction::Microphone),
            Shortcut::Help => return Ok(LocalAction::Help),
            Shortcut::Menu => return Ok(LocalAction::Menu),
            #[cfg(any(windows, target_os = "macos"))]
            Shortcut::BinaryClipboard => return Ok(LocalAction::BinaryClipboard),
            Shortcut::Release => self.suspended = !self.suspended,
            Shortcut::Fullscreen => {
                self.toggle_fullscreen(window)?;
                #[cfg(target_os = "macos")]
                return Ok(LocalAction::Continue);
            }
            Shortcut::PointerMode => {
                self.settings.pointer = match self.settings.pointer {
                    Pointer::Game => Pointer::Desktop,
                    Pointer::Desktop => Pointer::Game,
                }
            }
            Shortcut::Paste => match clipboard_input(client, window.subsystem()) {
                Err(error) => {
                    sdl2::messagebox::show_simple_message_box(
                        sdl2::messagebox::MessageBoxFlag::WARNING,
                        "Rustylight",
                        &error.to_string(),
                        Some(&*window),
                    )
                    .map_err(anyhow::Error::msg)?;
                }
                Ok(events) => {
                    for event in events {
                        client.send(event)?;
                    }
                }
            },
            Shortcut::Minimize => self.minimize(window)?,
            Shortcut::Cursor => self.cursor = !self.cursor,
            Shortcut::PointerLock => self.pointer_lock = !self.pointer_lock,
            Shortcut::KeyboardGrab => {
                self.settings.keyboard_grab = if window.keyboard_grab() {
                    KeyboardGrab::Off
                } else {
                    KeyboardGrab::Always
                }
            }
        }
        self.update_grab(window)?;
        Ok(LocalAction::Continue)
    }
}

/// The focus event that brings the handled state (`known`) to the window's (`actual`).
fn focus_change(known: bool, actual: bool) -> Option<WindowEvent> {
    match (known, actual) {
        (false, true) => Some(WindowEvent::FocusGained),
        (true, false) => Some(WindowEvent::FocusLost),
        _ => None,
    }
}

/// The fullscreen state SDL has to be given when macOS moved the window by itself: `flag` is
/// what SDL believes, `in_space` is where the window is. Exclusive fullscreen is no Space and
/// is left alone.
#[cfg(any(target_os = "macos", test))]
fn space_flag(flag: FullscreenType, in_space: bool) -> Option<FullscreenType> {
    match (flag, in_space) {
        (FullscreenType::Off, true) => Some(FullscreenType::Desktop),
        (FullscreenType::Desktop, false) => Some(FullscreenType::Off),
        _ => None,
    }
}

fn touch(action: u8, pointer: u32, x: f32, y: f32, pressure: f32) -> Input {
    Input::Touch {
        action,
        pointer,
        x,
        y,
        pressure,
    }
}

fn clipboard_input(client: &Client, video: &VideoSubsystem) -> Result<Vec<Input>> {
    let clipboard = video.clipboard();
    if !clipboard.has_clipboard_text() {
        return Ok(Vec::new());
    }
    let text = clipboard.clipboard_text().map_err(anyhow::Error::msg)?;
    ensure!(
        text.len() <= 8192,
        "Вставка поддерживает до 8 КиБ текста за раз."
    );
    if !client.supports_utf8_text() {
        ensure!(
            text.len() <= 256
                && text
                    .bytes()
                    .all(|byte| matches!(byte, 8 | 9 | 10 | 13 | 32..=126)),
            "Для этого хоста доступна вставка до 256 символов ASCII."
        );
        return Ok(vec![Input::Text(text.replace("\r\n", "\n"))]);
    }
    let mut events = Vec::new();
    let mut remaining = text.as_str();
    while !remaining.is_empty() {
        let (chunk, rest) = remaining.split_at(remaining.floor_char_boundary(256));
        events.push(Input::Utf8Text(chunk.to_owned()));
        remaining = rest;
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lost_focus_event_is_made_up_from_the_window_state() {
        assert_eq!(focus_change(false, true), Some(WindowEvent::FocusGained));
        assert_eq!(focus_change(true, false), Some(WindowEvent::FocusLost));
        assert_eq!(focus_change(true, true), None);
        assert_eq!(focus_change(false, false), None);
    }

    #[test]
    fn the_fullscreen_flag_follows_a_window_macos_moved_by_itself() {
        // The green button took the window to its Space, or Mission Control took it out.
        assert_eq!(
            space_flag(FullscreenType::Off, true),
            Some(FullscreenType::Desktop)
        );
        assert_eq!(
            space_flag(FullscreenType::Desktop, false),
            Some(FullscreenType::Off)
        );
        // SDL and the window agree: nothing to do on every other pass of the loop.
        assert_eq!(space_flag(FullscreenType::Off, false), None);
        assert_eq!(space_flag(FullscreenType::Desktop, true), None);
        assert_eq!(space_flag(FullscreenType::True, false), None);
    }

    #[test]
    fn the_metrics_panel_says_why_input_is_not_sent() {
        let mut controls = Controls::new(Playback::default(), Profile::default());
        assert!(
            controls
                .input_note()
                .is_some_and(|note| note.contains("не в фокусе"))
        );
        controls.focused = true;
        assert_eq!(controls.input_note(), None);
        controls.suspended = true;
        assert!(
            controls
                .input_note()
                .is_some_and(|note| note.contains("отпущены"))
        );
    }
}
