//! The events of the stream window. They are read in one place, in every phase of a session,
//! and routed by whether there is a stream to send input to; what a local action then does
//! depends on the phase.
use super::shell::Shell;
use crate::input::{
    controls::{Controls, LocalAction},
    gamepad::Pads,
};
use anyhow::Result;
use rustylight_app::Client;
use sdl2::event::Event;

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
        (LocalAction::Metrics | LocalAction::Help, _) => Decision::Nothing,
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
        handle_player_event(
            event,
            client,
            &mut self.stage.window,
            &mut self.controls,
            &mut self.pads,
            self.settings.gamepad_unfocused,
        )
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
