use rustylight_app::Input;
use sdl2::{
    keyboard::{Mod, Scancode},
    mouse::MouseButton,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// How the picture covers a window of another shape.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scaling {
    /// The whole picture, with black bars.
    #[default]
    Fit,
    /// The whole window; the picture's proportions change.
    Stretch,
    /// The whole window; the edges of the picture are cut off.
    Fill,
}

/// SDL scancodes are USB HID usages. GameStream expects physical keys mapped to Windows virtual keys.
pub fn key(scan: Scancode) -> Option<u16> {
    let n = scan as u16;
    Some(match n {
        4..=29 => 0x41 + n - 4,
        30..=38 => 0x31 + n - 30,
        39 => 0x30,
        40 | 88 => 0x0d,
        41 => 0x1b,
        42 => 0x08,
        43 => 0x09,
        44 => 0x20,
        45 => 0xbd,
        46 => 0xbb,
        47 => 0xdb,
        48 => 0xdd,
        49 | 50 => 0xdc,
        51 => 0xba,
        52 => 0xde,
        53 => 0xc0,
        54 => 0xbc,
        55 => 0xbe,
        56 => 0xbf,
        57 => 0x14,
        58..=69 => 0x70 + n - 58,
        70 => 0x2c,
        71 => 0x91,
        72 => 0x13,
        73 => 0x2d,
        74 => 0x24,
        75 => 0x21,
        76 => 0x2e,
        77 => 0x23,
        78 => 0x22,
        79 => 0x27,
        80 => 0x25,
        81 => 0x28,
        82 => 0x26,
        83 => 0x90,
        84 => 0x6f,
        85 => 0x6a,
        86 => 0x6d,
        87 => 0x6b,
        89..=97 => 0x61 + n - 89,
        98 => 0x60,
        99 => 0x6e,
        100 => 0xe2,
        101 => 0x5d,
        104..=115 => 0x7c + n - 104,
        224 => 0xa2,
        225 => 0xa0,
        226 => 0xa4,
        227 => 0x5b,
        228 => 0xa3,
        229 => 0xa1,
        230 => 0xa5,
        231 => 0x5c,
        _ => return None,
    })
}
pub fn mouse(b: MouseButton) -> Option<u8> {
    Some(match b {
        MouseButton::Left => 1,
        MouseButton::Middle => 2,
        MouseButton::Right => 3,
        MouseButton::X1 => 4,
        MouseButton::X2 => 5,
        _ => return None,
    })
}
pub fn short(value: i32) -> i16 {
    value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

#[derive(Clone, Copy)]
pub struct VideoArea {
    pub x: i32,
    pub y: i32,
    pub width: i16,
    pub height: i16,
}

impl VideoArea {
    /// Where the picture lands in the window with this scaling, as the native renderer
    /// draws it: centred, and for filling larger than the window on one axis.
    pub fn new(window: (u32, u32), video: (u32, u32), scaling: Scaling) -> Option<Self> {
        match scaling {
            Scaling::Fit => Self::fit(window, video),
            Scaling::Stretch => Self::sized(window, (u64::from(window.0), u64::from(window.1))),
            Scaling::Fill => {
                let (w, h) = (u64::from(window.0), u64::from(window.1));
                let (vw, vh) = (u64::from(video.0), u64::from(video.1));
                if vw == 0 || vh == 0 {
                    return None;
                }
                // The picture covers the window: the larger of the two scales.
                let (width, height) = if w * vh >= h * vw {
                    (w, w * vh / vw)
                } else {
                    (h * vw / vh, h)
                };
                Self::sized(window, (width, height))
            }
        }
    }

    /// A picture of this size centred in the window; it may overhang on both sides.
    fn sized(window: (u32, u32), (width, height): (u64, u64)) -> Option<Self> {
        if width < 2 || height < 2 {
            return None;
        }
        let offset = |outer: u32, inner: u64| -> Option<i32> {
            let outer = i64::from(outer);
            let inner = i64::try_from(inner).ok()?;
            i32::try_from((outer - inner) / 2).ok()
        };
        Some(Self {
            x: offset(window.0, width)?,
            y: offset(window.1, height)?,
            width: i16::try_from(width).ok()?,
            height: i16::try_from(height).ok()?,
        })
    }

    pub fn fit(window: (u32, u32), video: (u32, u32)) -> Option<Self> {
        let (w, h) = (u64::from(window.0), u64::from(window.1));
        let (vw, vh) = (u64::from(video.0), u64::from(video.1));
        if vw == 0 || vh == 0 {
            return None;
        }
        let width = w.min(h * vw / vh);
        let height = h.min(w * vh / vw);
        if width < 2 || height < 2 {
            return None;
        }
        Some(Self {
            x: i32::try_from((w - width) / 2).ok()?,
            y: i32::try_from((h - height) / 2).ok()?,
            width: i16::try_from(width).ok()?,
            height: i16::try_from(height).ok()?,
        })
    }

    pub fn position(self, x: i32, y: i32, clamp: bool) -> Option<(i16, i16, i16, i16)> {
        let x = x.saturating_sub(self.x);
        let y = y.saturating_sub(self.y);
        let (width, height) = (i32::from(self.width), i32::from(self.height));
        if !clamp && (!(0..width).contains(&x) || !(0..height).contains(&y)) {
            return None;
        }
        Some((
            x.clamp(0, width - 1) as i16,
            y.clamp(0, height - 1) as i16,
            self.width,
            self.height,
        ))
    }

    pub fn absolute(self, x: i32, y: i32, clamp: bool) -> Option<Input> {
        let (x, y, width, height) = self.position(x, y, clamp)?;
        Some(Input::MouseAbsolute {
            x,
            y,
            width,
            height,
        })
    }
}

pub enum Shortcut {
    Disconnect,
    Exit,
    Release,
    Fullscreen,
    Metrics,
    PointerMode,
    Paste,
    Minimize,
    Cursor,
    PointerLock,
    KeyboardGrab,
    NextDisplay,
    Microphone,
    Help,
    /// The stream menu: what the shortcuts do, for a keyboard or a controller.
    Menu,
    #[cfg(any(windows, target_os = "macos"))]
    BinaryClipboard,
}

impl Shortcut {
    fn from_key(key: Scancode, modifiers: Mod, macos: bool) -> Option<Self> {
        let alt = modifiers.intersects(Mod::LALTMOD | Mod::RALTMOD);
        let ctrl = modifiers.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD);
        let shift = modifiers.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD);
        if macos
            && key == Scancode::F
            && ctrl
            && !alt
            && !shift
            && modifiers.intersects(Mod::LGUIMOD | Mod::RGUIMOD)
        {
            return Some(Self::Fullscreen);
        }
        if alt && key == Scancode::Return {
            return Some(Self::Fullscreen);
        }
        if !alt || !ctrl || !shift {
            return None;
        }
        Some(match key {
            Scancode::Q => Self::Disconnect,
            Scancode::E => Self::Exit,
            Scancode::Z => Self::Release,
            Scancode::X => Self::Fullscreen,
            Scancode::S => Self::Metrics,
            Scancode::M => Self::PointerMode,
            Scancode::V => Self::Paste,
            Scancode::D => Self::Minimize,
            Scancode::C => Self::Cursor,
            Scancode::L => Self::PointerLock,
            Scancode::K => Self::KeyboardGrab,
            Scancode::N => Self::NextDisplay,
            Scancode::U => Self::Microphone,
            Scancode::H => Self::Help,
            Scancode::O => Self::Menu,
            #[cfg(any(windows, target_os = "macos"))]
            Scancode::B => Self::BinaryClipboard,
            _ => return None,
        })
    }
}

pub enum KeyEvent {
    Local(Shortcut),
    Remote(Input),
    Ignore,
}

#[derive(Default)]
pub struct Keyboard {
    remote: HashSet<Scancode>,
    local: HashSet<Scancode>,
}

impl Keyboard {
    pub fn update(
        &mut self,
        scancode: Scancode,
        modifiers: Mod,
        down: bool,
        repeat: bool,
    ) -> KeyEvent {
        if repeat {
            return KeyEvent::Ignore;
        }
        if down
            && let Some(action) = Shortcut::from_key(scancode, modifiers, cfg!(target_os = "macos"))
        {
            self.local.insert(scancode);
            return KeyEvent::Local(action);
        }
        if !down && self.local.remove(&scancode) {
            return KeyEvent::Ignore;
        }
        if let Some(code) = key(scancode)
            && if down {
                self.remote.insert(scancode)
            } else {
                self.remote.remove(&scancode)
            }
        {
            return KeyEvent::Remote(Input::Key { code, down });
        }
        KeyEvent::Ignore
    }

    /// A key the stream menu took: the host never sees it, and its release is not sent either,
    /// even when the menu has closed by then.
    pub fn keep_local(&mut self, scancode: Scancode) {
        self.remote.remove(&scancode);
        self.local.insert(scancode);
    }

    /// Every key counts as released: the host was told to release them, or the window lost
    /// its focus. That includes the key of a local shortcut whose release went elsewhere (the
    /// window was minimised, a dialog opened): kept, it would swallow the release of the
    /// next ordinary press of that key and leave it held on the host.
    pub fn reset(&mut self) {
        self.remote.clear();
        self.local.clear();
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_coordinates_follow_stretched_and_filled_pictures() {
        // Stretched: the window is the picture.
        let stretched = VideoArea::new((1000, 1000), (1920, 1080), Scaling::Stretch).unwrap();
        assert_eq!(
            stretched.position(500, 500, false),
            Some((500, 500, 1000, 1000))
        );
        // Filled: 1000 × 1000 shows the middle of a 1778 × 1000 picture.
        let filled = VideoArea::new((1000, 1000), (1920, 1080), Scaling::Fill).unwrap();
        assert_eq!(
            (filled.x, filled.y, filled.width, filled.height),
            (-388, 0, 1777, 1000)
        );
        assert_eq!(filled.position(0, 0, false), Some((388, 0, 1777, 1000)));
        assert_eq!(
            filled.position(500, 999, false),
            Some((888, 999, 1777, 1000))
        );
        // A wide window cuts the top and bottom instead.
        let wide = VideoArea::new((2000, 500), (1920, 1080), Scaling::Fill).unwrap();
        assert_eq!(
            (wide.x, wide.y, wide.width, wide.height),
            (0, -312, 2000, 1125)
        );
        // Fit is the letterboxed area as before.
        let fit = VideoArea::new((1000, 1000), (1920, 1080), Scaling::Fit).unwrap();
        assert_eq!((fit.x, fit.y, fit.width, fit.height), (0, 219, 1000, 562));
    }

    #[test]
    fn macos_fullscreen_chord_uses_the_stream_shortcut() {
        let chord = Mod::RCTRLMOD | Mod::LGUIMOD;
        assert!(matches!(
            Shortcut::from_key(Scancode::F, chord, true),
            Some(Shortcut::Fullscreen)
        ));
        assert!(Shortcut::from_key(Scancode::F, chord, false).is_none());
        assert!(Shortcut::from_key(Scancode::F, Mod::LGUIMOD, true).is_none());
        assert!(Shortcut::from_key(Scancode::F, chord | Mod::LSHIFTMOD, true).is_none());
        assert!(Shortcut::from_key(Scancode::F, chord | Mod::LALTMOD, true).is_none());
        assert!(matches!(
            Shortcut::from_key(Scancode::Return, Mod::LALTMOD, true),
            Some(Shortcut::Fullscreen)
        ));
    }

    #[test]
    fn physical_keys_include_both_modifiers_and_oem() {
        assert_eq!(key(Scancode::RCtrl), Some(0xa3));
        assert_eq!(key(Scancode::LCtrl), Some(0xa2));
        assert_eq!(key(Scancode::Semicolon), Some(0xba));
        assert_eq!(key(Scancode::W), Some(0x57));
    }

    #[test]
    fn absolute_coordinates_follow_letterboxed_video_and_reach_edges() {
        let area = VideoArea::fit((1000, 1000), (1920, 1080)).unwrap();
        assert!(area.position(0, 218, false).is_none());
        assert_eq!(area.position(0, 219, false), Some((0, 0, 1000, 562)));
        assert_eq!(area.position(999, 999, true), Some((999, 561, 1000, 562)));
        assert!(area.position(1000, 500, false).is_none());
    }

    #[test]
    fn a_shortcut_key_released_out_of_focus_does_not_stick_on_the_host() {
        let chord = Mod::LCTRLMOD | Mod::LSHIFTMOD | Mod::LALTMOD;
        let mut keys = Keyboard::default();
        // Minimise: the window loses focus and never sees D released.
        assert!(matches!(
            keys.update(Scancode::D, chord, true, false),
            KeyEvent::Local(Shortcut::Minimize)
        ));
        keys.reset();
        // Back in the window, D is an ordinary key again: pressed and released on the host.
        assert!(matches!(
            keys.update(Scancode::D, Mod::NOMOD, true, false),
            KeyEvent::Remote(Input::Key {
                code: 0x44,
                down: true
            })
        ));
        assert!(matches!(
            keys.update(Scancode::D, Mod::NOMOD, false, false),
            KeyEvent::Remote(Input::Key {
                code: 0x44,
                down: false
            })
        ));
        // A shortcut that keeps the focus: its key's release reaches neither side.
        assert!(matches!(
            keys.update(Scancode::S, chord, true, false),
            KeyEvent::Local(Shortcut::Metrics)
        ));
        keys.reset();
        assert!(matches!(
            keys.update(Scancode::S, Mod::NOMOD, false, false),
            KeyEvent::Ignore
        ));
    }

    #[test]
    fn the_menu_has_its_own_chord() {
        let chord = Mod::LCTRLMOD | Mod::LSHIFTMOD | Mod::LALTMOD;
        assert!(matches!(
            Shortcut::from_key(Scancode::O, chord, false),
            Some(Shortcut::Menu)
        ));
        assert!(Shortcut::from_key(Scancode::O, Mod::LCTRLMOD, false).is_none());
    }

    #[test]
    fn a_key_the_menu_took_is_never_released_on_the_host() {
        let mut keys = Keyboard::default();
        // Enter picks an item: the press went into the menu, not to the host.
        assert!(matches!(
            keys.update(Scancode::Return, Mod::NOMOD, true, false),
            KeyEvent::Remote(_)
        ));
        keys.keep_local(Scancode::Return);
        // The menu closed before the key came up: the release stays here too.
        assert!(matches!(
            keys.update(Scancode::Return, Mod::NOMOD, false, false),
            KeyEvent::Ignore
        ));
    }

    #[test]
    fn local_shortcut_consumes_repeats_and_release_when_modifiers_change() {
        let chord = Mod::LCTRLMOD | Mod::LSHIFTMOD | Mod::RALTMOD;
        let mut keys = Keyboard::default();
        assert!(matches!(
            keys.update(Scancode::S, chord, true, false),
            KeyEvent::Local(Shortcut::Metrics)
        ));
        assert!(matches!(
            keys.update(Scancode::S, Mod::NOMOD, true, true),
            KeyEvent::Ignore
        ));
        assert!(matches!(
            keys.update(Scancode::S, Mod::NOMOD, false, false),
            KeyEvent::Ignore
        ));
        assert!(matches!(
            keys.update(Scancode::S, Mod::NOMOD, true, false),
            KeyEvent::Remote(Input::Key {
                code: 83,
                down: true
            })
        ));
        keys.reset();
        assert!(matches!(
            keys.update(Scancode::S, Mod::NOMOD, false, false),
            KeyEvent::Ignore
        ));
    }
}
