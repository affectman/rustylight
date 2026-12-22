//! The events of the stream window. They are read in one place, in every phase of a session,
//! and routed by whether there is a stream to send input to; what a local action then does
//! depends on the phase.
use super::{
    menu::{self, Choice, Item},
    shell::Shell,
};
use crate::input::{
    controls::{Controls, LocalAction, MenuInput},
    gamepad::Pads,
    keyboard::Shortcut,
};
use anyhow::Result;
use rustylight_app::{Client, Input};
use sdl2::{controller::Axis, event::Event, video::FullscreenType};
use std::time::Instant;

/// Where a session is. The window answers in all three; input reaches the host in one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    /// The host is starting the app.
    Connecting,
    Streaming,
    /// The connection was lost and is being resumed.
    Recovering,
}

/// What a local action does in a phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Nothing,
    /// End the session; while connecting, give the start up.
    Leave {
        exit_launcher: bool,
    },
    ToggleMetrics,
    ToggleHelp,
    /// Leave, and end the game on the host.
    EndGame,
    /// Leave, and put the host computer to sleep.
    Sleep,
    /// An action that needs the stream.
    Stream(LocalAction),
}

/// The one table of what the window's actions mean. Leaving works in every phase. The metrics
/// panel exists once there is a stream to measure and stays through a recovery; the list of
/// shortcuts and everything that talks to the host need the stream itself.
pub(super) fn decide(phase: Phase, action: LocalAction) -> Decision {
    match (action, phase) {
        (LocalAction::Continue, _) => Decision::Nothing,
        (LocalAction::Disconnect, _) => Decision::Leave {
            exit_launcher: false,
        },
        (LocalAction::Exit, _) => Decision::Leave {
            exit_launcher: true,
        },
        (LocalAction::Metrics, Phase::Streaming | Phase::Recovering) => Decision::ToggleMetrics,
        (LocalAction::Help, Phase::Streaming) => Decision::ToggleHelp,
        (LocalAction::EndGame, Phase::Streaming) => Decision::EndGame,
        (LocalAction::Sleep, Phase::Streaming) => Decision::Sleep,
        // The shell opens and closes the menu itself, and only with a stream.
        (LocalAction::Menu, _) => Decision::Nothing,
        (
            LocalAction::Metrics | LocalAction::Help | LocalAction::EndGame | LocalAction::Sleep,
            _,
        ) => Decision::Nothing,
        (action, Phase::Streaming) => Decision::Stream(action),
        _ => Decision::Nothing,
    }
}

impl Shell {
    /// The focus event SDL owes, if any: handled like the real one at the start of every pass
    /// over the events, in every phase, so input cannot stay dead (or grabbed) because an event
    /// was lost. On a Mac the same moment settles where the window is: macOS may have moved it
    /// between its Space and the desktop without SDL.
    pub(super) fn focus_event(&mut self) -> Option<Event> {
        #[cfg(target_os = "macos")]
        if let Err(error) = self.controls.follow_space(&mut self.stage.window) {
            eprintln!("The window's Space was not followed: {error:#}");
        }
        self.controls.focus_event(&self.stage.window)
    }

    /// The next event of this pass: the owed focus event first, then the one the last wait
    /// took, then SDL's queue. Nothing else in the session reads the queue.
    pub(super) fn next_event(&mut self, focus: &mut Option<Event>) -> Option<Event> {
        focus
            .take()
            .or_else(|| self.waited.take())
            .or_else(|| self.events.poll_event())
    }

    /// Sleeps until SDL has an event (input, or the stream's wakeup) or `timeout` passes. The
    /// event is kept for the next pass.
    pub(super) fn wait(&mut self, timeout: std::time::Duration) {
        if self.waited.is_none() {
            let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
            self.waited = self.events.wait_event_timeout(ms);
        }
    }

    /// Routes an event. With a stream (`link`) it goes to the host, the controllers and the
    /// shortcuts; without one only the shortcuts that work on the window itself answer.
    pub(super) fn dispatch(&mut self, event: Event, link: Option<&Client>) -> Result<LocalAction> {
        let Some(client) = link else {
            let action = self
                .controls
                .handle_offline(event, &mut self.stage.window)?;
            return Ok(action.unwrap_or(LocalAction::Continue));
        };
        if matches!(event, Event::ClipboardUpdate { .. }) {
            self.extras
                .local_clipboard(client, &self.stage.video, self.controls.is_focused());
            return Ok(LocalAction::Continue);
        }
        self.track_chord(&event);
        if self.menu.is_open() {
            return self.dispatch_in_menu(event, client);
        }
        let action = handle_player_event(
            event,
            client,
            &mut self.stage.window,
            &mut self.controls,
            &mut self.pads,
            self.settings.gamepad_unfocused,
        )?;
        if action == LocalAction::Menu {
            self.toggle_menu(client)?;
            return Ok(LocalAction::Continue);
        }
        Ok(action)
    }

    /// Select and Start on a controller, for the chord that opens the menu. The buttons still
    /// reach the game until the menu opens, as on Android.
    fn track_chord(&mut self, event: &Event) {
        let now = Instant::now();
        match *event {
            Event::ControllerButtonDown { which, button, .. } => {
                self.chord.button(which, button, true, now);
            }
            Event::ControllerButtonUp { which, button, .. } => {
                self.chord.button(which, button, false, now);
            }
            Event::ControllerDeviceRemoved { which, .. } => self.chord.removed(which),
            _ => {}
        }
    }

    /// Opens or closes the stream menu. Opening releases every key, button and stick on the
    /// host, so nothing stays held in the game while the menu has the input.
    pub(super) fn toggle_menu(&mut self, client: &Client) -> Result<()> {
        if self.menu.is_open() {
            self.menu.close();
            return Ok(());
        }
        self.menu.open();
        self.stick = menu::Stick::default();
        self.controls.release(client)?;
        self.pads.release(client)
    }

    /// An event while the menu is open: the arrows, the D-pad and the left stick move through
    /// it, Enter or A runs an entry, Escape or B goes back. Nothing reaches the host; controllers
    /// that come and go are still announced.
    fn dispatch_in_menu(&mut self, event: Event, client: &Client) -> Result<LocalAction> {
        let gamepad_active = self.controls.is_focused() || self.settings.gamepad_unfocused;
        let key = match event {
            Event::ControllerDeviceAdded { which, .. } => {
                self.pads.added(client, which)?;
                None
            }
            Event::ControllerDeviceRemoved { which, .. } => {
                self.pads.removed(client, which)?;
                None
            }
            Event::ControllerButtonDown { button, .. } if gamepad_active => {
                menu::button_key(button)
            }
            Event::ControllerAxisMotion {
                axis: Axis::LeftY,
                value,
                ..
            } if gamepad_active => self.stick.vertical(value),
            Event::ControllerButtonDown { .. }
            | Event::ControllerButtonUp { .. }
            | Event::ControllerAxisMotion { .. }
            | Event::ControllerTouchpadDown { .. }
            | Event::ControllerTouchpadMotion { .. }
            | Event::ControllerTouchpadUp { .. }
            | Event::ControllerSensorUpdated { .. } => None,
            event => match self
                .controls
                .handle_in_menu(event, client, &mut self.stage.window)?
            {
                MenuInput::Nothing => None,
                MenuInput::Key(key) => Some(key),
                MenuInput::Action(LocalAction::Menu) => {
                    self.menu.close();
                    return Ok(LocalAction::Continue);
                }
                MenuInput::Action(action) => return Ok(action),
            },
        };
        let Some(key) = key else {
            return Ok(LocalAction::Continue);
        };
        match self.menu.key(key) {
            Choice::Stay => Ok(LocalAction::Continue),
            Choice::Close => {
                self.menu.close();
                Ok(LocalAction::Continue)
            }
            Choice::Run(item) => self.run_menu_item(item, client),
        }
    }

    /// Carries out an entry. Switches (metrics, fullscreen, microphone) keep the menu open so
    /// their new state shows; everything else closes it first.
    fn run_menu_item(&mut self, item: Item, client: &Client) -> Result<LocalAction> {
        if !matches!(item, Item::Metrics | Item::Fullscreen | Item::Microphone) {
            self.menu.close();
        }
        Ok(match item {
            Item::Resume => LocalAction::Continue,
            Item::Metrics => LocalAction::Metrics,
            Item::Fullscreen => {
                self.controls
                    .run_shortcut(Shortcut::Fullscreen, client, &mut self.stage.window)?;
                LocalAction::Continue
            }
            Item::NextDisplay => LocalAction::NextDisplay,
            Item::Microphone => LocalAction::Microphone,
            #[cfg(any(windows, target_os = "macos"))]
            Item::Files => LocalAction::BinaryClipboard,
            Item::AltTab | Item::SystemKey => {
                for &(code, down) in menu::keys(item) {
                    client.send(Input::Key { code, down })?;
                }
                LocalAction::Continue
            }
            Item::Disconnect => LocalAction::Disconnect,
            Item::EndGame => LocalAction::EndGame,
            Item::Sleep => LocalAction::Sleep,
            Item::Exit => LocalAction::Exit,
        })
    }

    /// Whether the window is fullscreen now, for the menu's entry.
    pub(super) fn fullscreen(&self) -> bool {
        self.stage.window.fullscreen_state() != FullscreenType::Off
    }

    /// Opens the menu when Select and Start have been held long enough. Once per pass.
    pub(super) fn menu_chord(&mut self, client: &Client) -> Result<()> {
        if self.chord.due(Instant::now()) {
            self.toggle_menu(client)?;
        }
        Ok(())
    }
}

/// An event while the stream is up: controllers go to the host, the rest to [`Controls`].
fn handle_player_event(
    event: Event,
    client: &Client,
    window: &mut sdl2::video::Window,
    controls: &mut Controls,
    pads: &mut Pads,
    gamepad_unfocused: bool,
) -> Result<LocalAction> {
    let gamepad_active = controls.is_focused() || gamepad_unfocused;
    let input = match event {
        Event::ControllerDeviceAdded { which, .. } => {
            pads.added(client, which)?;
            None
        }
        Event::ControllerDeviceRemoved { which, .. } => {
            pads.removed(client, which)?;
            None
        }
        Event::ControllerAxisMotion { which, .. } if gamepad_active => pads.state(which),
        Event::ControllerButtonDown { which, button, .. }
        | Event::ControllerButtonUp { which, button, .. }
            if gamepad_active =>
        {
            pads.button(
                client,
                which,
                button,
                matches!(event, Event::ControllerButtonDown { .. }),
            )?;
            None
        }
        Event::ControllerTouchpadDown {
            which,
            touchpad: 0,
            finger,
            x,
            y,
            pressure,
            ..
        }
        | Event::ControllerTouchpadMotion {
            which,
            touchpad: 0,
            finger,
            x,
            y,
            pressure,
            ..
        }
        | Event::ControllerTouchpadUp {
            which,
            touchpad: 0,
            finger,
            x,
            y,
            pressure,
            ..
        } if gamepad_active => {
            let action = match event {
                Event::ControllerTouchpadDown { .. } => 1,
                Event::ControllerTouchpadUp { .. } => 2,
                _ => 3,
            };
            pads.touch(which, action, finger, [x, y, pressure])
        }
        Event::ControllerSensorUpdated {
            which,
            sensor,
            data,
            ..
        } if gamepad_active => pads.motion(which, sensor, data),
        _ => {
            let action = controls.handle(event, client, window)?;
            if matches!(action, LocalAction::FocusLost) && !gamepad_unfocused {
                pads.release(client)?;
            }
            return Ok(action);
        }
    };
    if let Some(input) = input {
        client.send(input)?;
    }
    Ok(LocalAction::Continue)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHASES: [Phase; 3] = [Phase::Connecting, Phase::Streaming, Phase::Recovering];

    #[test]
    fn the_window_can_be_left_in_every_phase() {
        for phase in PHASES {
            assert_eq!(
                decide(phase, LocalAction::Disconnect),
                Decision::Leave {
                    exit_launcher: false
                }
            );
            assert_eq!(
                decide(phase, LocalAction::Exit),
                Decision::Leave {
                    exit_launcher: true
                }
            );
        }
    }

    #[test]
    fn the_panels_follow_the_stream() {
        assert_eq!(
            decide(Phase::Connecting, LocalAction::Metrics),
            Decision::Nothing
        );
        assert_eq!(
            decide(Phase::Streaming, LocalAction::Metrics),
            Decision::ToggleMetrics
        );
        assert_eq!(
            decide(Phase::Recovering, LocalAction::Metrics),
            Decision::ToggleMetrics
        );
        assert_eq!(
            decide(Phase::Streaming, LocalAction::Help),
            Decision::ToggleHelp
        );
        for phase in [Phase::Connecting, Phase::Recovering] {
            assert_eq!(decide(phase, LocalAction::Help), Decision::Nothing);
        }
    }

    #[test]
    fn the_game_is_ended_and_the_computer_put_to_sleep_only_from_a_stream() {
        assert_eq!(
            decide(Phase::Streaming, LocalAction::EndGame),
            Decision::EndGame
        );
        assert_eq!(
            decide(Phase::Streaming, LocalAction::Sleep),
            Decision::Sleep
        );
        for phase in [Phase::Connecting, Phase::Recovering] {
            assert_eq!(decide(phase, LocalAction::EndGame), Decision::Nothing);
            assert_eq!(decide(phase, LocalAction::Sleep), Decision::Nothing);
        }
        // The shell handles the menu before the table: nothing here for any phase.
        for phase in PHASES {
            assert_eq!(decide(phase, LocalAction::Menu), Decision::Nothing);
        }
    }

    #[test]
    fn what_needs_the_host_waits_for_the_stream() {
        for action in [
            LocalAction::FocusLost,
            LocalAction::FocusGained,
            LocalAction::NextDisplay,
            LocalAction::Microphone,
        ] {
            assert_eq!(decide(Phase::Streaming, action), Decision::Stream(action));
            for phase in [Phase::Connecting, Phase::Recovering] {
                assert_eq!(decide(phase, action), Decision::Nothing);
            }
        }
        for phase in PHASES {
            assert_eq!(decide(phase, LocalAction::Continue), Decision::Nothing);
        }
    }
}
