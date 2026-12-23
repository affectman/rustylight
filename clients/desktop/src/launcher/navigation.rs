//! Controller input for the launcher window. The stream window has its own handling in
//! `gamepad.rs`; here buttons only become launcher commands while the launcher is focused.
use anyhow::Result;
use rustylight_launcher::{Command, Controller};
use sdl2::{
    EventPump, GameControllerSubsystem,
    controller::{Button, GameController},
    event::Event,
};
use std::time::{Duration, Instant};

const MAX_CONTROLLERS: usize = 16;
const REPEAT_DELAY: Duration = Duration::from_millis(320);
const REPEAT_INTERVAL: Duration = Duration::from_millis(110);

pub struct LauncherNavigation {
    controllers: Vec<GameController>,
    subsystem: GameControllerSubsystem,
    events: EventPump,
    repeating: Option<(u32, Button, Instant)>,
    /// The controllers were closed for a stream window and are opened again after it.
    released: bool,
}

impl LauncherNavigation {
    pub fn open() -> Result<Self> {
        // SDL would turn a request to end the program (SIGTERM at the end of a desktop session,
        // Ctrl+C) into an event only the stream's window reads.
        sdl2::hint::set("SDL_NO_SIGNAL_HANDLERS", "1");
        let sdl = sdl2::init().map_err(anyhow::Error::msg)?;
        let mut nav = Self {
            controllers: Vec::new(),
            subsystem: sdl.game_controller().map_err(anyhow::Error::msg)?,
            events: sdl.event_pump().map_err(anyhow::Error::msg)?,
            repeating: None,
            released: false,
        };
        nav.open_all();
        Ok(nav)
    }

    fn open_all(&mut self) {
        match self.subsystem.num_joysticks() {
            Ok(count) => {
                for index in 0..count {
                    self.add(index);
                }
            }
            Err(error) => eprintln!("Controllers: {error}"),
        }
    }

    /// Closes the controllers while a stream window runs and opens them again after it.
    fn follow_viewer(&mut self) {
        let running = super::VIEWER_RUNNING.load(std::sync::atomic::Ordering::Acquire);
        if running && !self.released {
            self.controllers.clear();
            self.repeating = None;
            self.released = true;
        } else if !running && self.released {
            self.released = false;
            self.open_all();
        }
    }

    fn add(&mut self, index: u32) {
        if self.controllers.len() == MAX_CONTROLLERS || !self.subsystem.is_game_controller(index) {
            return;
        }
        match self.subsystem.open(index) {
            Ok(controller)
                if !self
                    .controllers
                    .iter()
                    .any(|known| known.instance_id() == controller.instance_id()) =>
            {
                self.controllers.push(controller);
            }
            Ok(_) => {}
            Err(error) => eprintln!("Controller {index}: {error}"),
        }
    }
}

impl Controller for LauncherNavigation {
    fn connected(&self) -> bool {
        !self.controllers.is_empty()
    }

    /// Reads pending controller events. Commands are produced only while the launcher window
    /// has focus; held directions repeat like a keyboard.
    fn poll(&mut self, focused: bool) -> Vec<Command> {
        self.follow_viewer();
        let events: Vec<_> = self.events.poll_iter().collect();
        let now = Instant::now();
        let mut commands = Vec::new();
        if !focused {
            self.repeating = None;
        }
        for event in events {
            match event {
                Event::ControllerDeviceAdded { which, .. } if !self.released => self.add(which),
                Event::ControllerDeviceRemoved { which, .. } => {
                    self.controllers.retain(|pad| pad.instance_id() != which);
                    if self
                        .repeating
                        .is_some_and(|(instance, _, _)| instance == which)
                    {
                        self.repeating = None;
                    }
                }
                Event::ControllerButtonDown { which, button, .. }
                    if focused
                        && self
                            .controllers
                            .iter()
                            .any(|pad| pad.instance_id() == which) =>
                {
                    commands.extend(command(button));
                    if is_direction(button) {
                        self.repeating = Some((which, button, now + REPEAT_DELAY));
                    }
                }
                Event::ControllerButtonUp { which, button, .. }
                    if self
                        .repeating
                        .is_some_and(|(instance, held, _)| instance == which && held == button) =>
                {
                    self.repeating = None;
                }
                _ => {}
            }
        }
        if let Some((_, button, next)) = &mut self.repeating
            && *next <= now
        {
            commands.extend(command(*button));
            *next = now + REPEAT_INTERVAL;
        }
        commands
    }
}

fn is_direction(button: Button) -> bool {
    matches!(
        button,
        Button::DPadUp | Button::DPadDown | Button::DPadLeft | Button::DPadRight
    )
}

/// Xbox layout: A accepts, B goes back, Y opens the menu of the focused tile, X searches again,
/// shoulder buttons switch between Home, Profiles and Settings.
pub fn command(button: Button) -> Option<Command> {
    Some(match button {
        Button::DPadUp => Command::Up,
        Button::DPadDown => Command::Down,
        Button::DPadLeft => Command::Left,
        Button::DPadRight => Command::Right,
        Button::A => Command::Accept,
        Button::B => Command::Back,
        Button::Y => Command::Menu,
        Button::X => Command::Refresh,
        Button::LeftShoulder => Command::PreviousPage,
        Button::RightShoulder => Command::NextPage,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdl_virtual_controller_hotplug_routes_accept_only_while_focused() {
        use sdl2::sys::{
            SDL_JoystickAttachVirtual, SDL_JoystickDetachVirtual, SDL_JoystickFromInstanceID,
            SDL_JoystickGetDeviceInstanceID, SDL_JoystickSetVirtualButton, SDL_JoystickType,
        };
        let mut navigation = LauncherNavigation::open().unwrap();
        // SAFETY: SDL's controller subsystem has been initialized on this thread.
        let index = unsafe {
            SDL_JoystickAttachVirtual(SDL_JoystickType::SDL_JOYSTICK_TYPE_GAMECONTROLLER, 6, 21, 0)
        };
        assert!(index >= 0);
        navigation.poll(true);
        // SAFETY: The device index belongs to the virtual controller attached above. The
        // controller remains open while checking and updating its virtual button state.
        let (id, joystick) = unsafe {
            let id = SDL_JoystickGetDeviceInstanceID(index);
            (id, SDL_JoystickFromInstanceID(id))
        };
        assert!(id >= 0 && !joystick.is_null());
        assert!(navigation.connected());
        assert_eq!(
            unsafe { SDL_JoystickSetVirtualButton(joystick, Button::A as i32, 1) },
            0
        );
        assert!(navigation.poll(true).contains(&Command::Accept));
        // SAFETY: The virtual controller is still open on this thread.
        assert_eq!(
            unsafe { SDL_JoystickSetVirtualButton(joystick, Button::B as i32, 1) },
            0
        );
        assert!(
            navigation.poll(false).is_empty(),
            "unfocused launcher ignores buttons"
        );
        // SAFETY: This only removes the virtual controller created by this test.
        assert_eq!(unsafe { SDL_JoystickDetachVirtual(index) }, 0);
        navigation.poll(true);
        assert!(
            navigation
                .controllers
                .iter()
                .all(|pad| pad.instance_id() != id as u32)
        );
    }

    #[test]
    fn buttons_map_to_distinct_launcher_commands() {
        assert_eq!(command(Button::A), Some(Command::Accept));
        assert_eq!(command(Button::B), Some(Command::Back));
        assert_eq!(command(Button::Y), Some(Command::Menu));
        assert_eq!(command(Button::DPadUp), Some(Command::Up));
        assert_eq!(command(Button::RightShoulder), Some(Command::NextPage));
        assert_eq!(command(Button::Guide), None);
        assert!(is_direction(Button::DPadLeft) && !is_direction(Button::A));
    }
}
