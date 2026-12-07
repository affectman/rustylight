//! The keys of an LG remote and a keyboard as SDL2-webOS reports them.
use rustylight_launcher::Command;
use rustylight_tv::remote::RemoteKey;
use sdl2::{controller::Button, keyboard::Keycode};
use slint::{SharedString, platform::Key};

/// SDL turns a scancode without a key symbol into a keycode with this bit set.
const SCANCODE_MASK: i32 = 1 << 30;

/// The webOS scancodes of SDL2-webOS (`SDL_scancode.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebosKey {
    Back,
    CursorShown,
    CursorHidden,
    Red,
    Green,
    Yellow,
    Blue,
    Exit,
    /// Home, Guide, channel keys and numbers: the TV keeps them.
    Other,
}

pub fn webos(code: Keycode) -> Option<WebosKey> {
    let raw = code.into_i32();
    if raw & SCANCODE_MASK == 0 {
        return None;
    }
    Some(match raw & !SCANCODE_MASK {
        482 => WebosKey::Back,
        484 => WebosKey::CursorShown,
        485 => WebosKey::CursorHidden,
        486 => WebosKey::Red,
        487 => WebosKey::Green,
        488 => WebosKey::Yellow,
        489 => WebosKey::Blue,
        505 => WebosKey::Exit,
        340..=351 | 384 | 480 | 481 | 495 => WebosKey::Other,
        _ => return None,
    })
}

pub fn is_webos(code: Keycode) -> bool {
    webos(code).is_some()
}

/// The remote's meaning of a key: arrows, OK, Back and the colour keys.
pub fn remote(code: Keycode) -> Option<RemoteKey> {
    if let Some(key) = webos(code) {
        return match key {
            WebosKey::Back => Some(RemoteKey::Back),
            WebosKey::Red => Some(RemoteKey::Red),
            WebosKey::Green => Some(RemoteKey::Green),
            WebosKey::Yellow => Some(RemoteKey::Yellow),
            WebosKey::Blue => Some(RemoteKey::Blue),
            _ => None,
        };
    }
    Some(match code {
        Keycode::UP => RemoteKey::Up,
        Keycode::DOWN => RemoteKey::Down,
        Keycode::LEFT => RemoteKey::Left,
        Keycode::RIGHT => RemoteKey::Right,
        Keycode::RETURN | Keycode::KP_ENTER => RemoteKey::Ok,
        _ => return None,
    })
}

/// A key Slint knows by name; printable keys arrive as text input instead.
pub fn slint_key(code: Keycode) -> Option<SharedString> {
    let key = match code {
        Keycode::UP => Key::UpArrow,
        Keycode::DOWN => Key::DownArrow,
        Keycode::LEFT => Key::LeftArrow,
        Keycode::RIGHT => Key::RightArrow,
        Keycode::RETURN | Keycode::KP_ENTER => Key::Return,
        Keycode::ESCAPE => Key::Escape,
        Keycode::BACKSPACE => Key::Backspace,
        Keycode::TAB => Key::Tab,
        Keycode::DELETE => Key::Delete,
        Keycode::HOME => Key::Home,
        Keycode::END => Key::End,
        Keycode::PAGEUP => Key::PageUp,
        Keycode::PAGEDOWN => Key::PageDown,
        Keycode::MENU | Keycode::APPLICATION => Key::Menu,
        Keycode::F10 => Key::F10,
        Keycode::F5 => Key::F5,
        _ => return None,
    };
    Some(key.into())
}

/// A controller button in the launcher.
pub fn pad_command(button: Button) -> Option<Command> {
    Some(match button {
        Button::DPadUp => Command::Up,
        Button::DPadDown => Command::Down,
        Button::DPadLeft => Command::Left,
        Button::DPadRight => Command::Right,
        Button::A => Command::Accept,
        Button::B => Command::Back,
        Button::X | Button::Y | Button::Start => Command::Menu,
        Button::LeftShoulder => Command::PreviousPage,
        Button::RightShoulder => Command::NextPage,
        _ => return None,
    })
}
