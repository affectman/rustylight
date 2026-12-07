//! The TV remote: what its keys mean in the launcher and in a session, and the cursor its
//! arrows drive on the host.
//!
//! [`RemoteCursor`] is the logic of Android TV's `RemotePointer.kt`: a tap nudges the cursor, a held arrow glides with
//! acceleration, OK clicks on release and a long OK is a right click. Time is passed in, so the
//! tests need no clock.
use rustylight_app::Input;
use rustylight_launcher::Command;
use std::collections::BTreeMap;

/// The remote's keys a TV app handles, whatever the platform calls them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RemoteKey {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    Red,
    Green,
    Yellow,
    Blue,
}

impl RemoteKey {
    fn delta(self) -> (i32, i32) {
        match self {
            Self::Up => (0, -1),
            Self::Down => (0, 1),
            Self::Left => (-1, 0),
            Self::Right => (1, 0),
            _ => (0, 0),
        }
    }

    fn is_arrow(self) -> bool {
        self.delta() != (0, 0)
    }

    /// The launcher's command for this key. Red opens the tile menu: an LG remote has no
    /// menu key and its pointer no right button.
    pub fn command(self) -> Option<Command> {
        Some(match self {
            Self::Up => Command::Up,
            Self::Down => Command::Down,
            Self::Left => Command::Left,
            Self::Right => Command::Right,
            Self::Ok => Command::Accept,
            Self::Back => Command::Back,
            Self::Red => Command::Menu,
            Self::Green => Command::Refresh,
            Self::Yellow => Command::PreviousPage,
            Self::Blue => Command::NextPage,
        })
    }

    /// Windows virtual key the host gets when the arrows and OK are keys, not the cursor.
    pub fn virtual_key(self) -> Option<u16> {
        Some(match self {
            Self::Left => 0x25,
            Self::Up => 0x26,
            Self::Right => 0x27,
            Self::Down => 0x28,
            Self::Ok => 0x0d,
            _ => return None,
        })
    }
}

/// Speeds are for a 1080p stream; [`RemoteCursor::scale`] follows the stream height.
const NUDGE_PX: f32 = 4.;
const GLIDE_AFTER_MS: u64 = 150;
const START_PX_PER_S: f32 = 250.;
const TOP_PX_PER_S: f32 = 1500.;
const RAMP_MS: u64 = 900;
/// Some IR remotes repeat a held arrow as presses and releases; the glide keeps its speed.
const REPRESS_MS: u64 = 120;
/// A frame that comes late moves at most this far, not in one jump.
const MAX_STEP_MS: u64 = 50;
const LEFT_BUTTON: u8 = 1;
const RIGHT_BUTTON: u8 = 3;
const LONG_PRESS_MS: u64 = 500;

/// The host's cursor driven by the arrows and OK. Times are milliseconds on any clock.
#[derive(Debug)]
pub struct RemoteCursor {
    pub scale: f32,
    /// Held arrows and when their glide started.
    held: BTreeMap<RemoteKey, u64>,
    /// Released arrows: when their glide started and when they were let go.
    released: BTreeMap<RemoteKey, (u64, u64)>,
    last_tick: Option<u64>,
    rest: (f32, f32),
    ok_down: Option<u64>,
    ok_long: bool,
}

impl Default for RemoteCursor {
    fn default() -> Self {
        Self {
            scale: 1.,
            held: BTreeMap::new(),
            released: BTreeMap::new(),
            last_tick: None,
            rest: (0., 0.),
            ok_down: None,
            ok_long: false,
        }
    }
}

impl RemoteCursor {
    /// A cursor for a stream this many pixels high.
    pub fn for_height(height: u32) -> Self {
        Self {
            scale: height as f32 / 1080.,
            ..Self::default()
        }
    }

    /// A key's first press or its release; repeats of a held key are not passed in. Returns
    /// what the host receives now.
    pub fn press(&mut self, key: RemoteKey, down: bool, now: u64) -> Vec<Input> {
        let mut out = vec![];
        if key == RemoteKey::Ok {
            if down {
                if self.ok_down.is_none() {
                    self.ok_down = Some(now);
                    self.ok_long = false;
                }
            } else {
                let pressed = self.ok_down.take().is_some();
                if pressed && !self.ok_long {
                    click(&mut out, LEFT_BUTTON);
                }
                self.ok_long = false;
            }
            return out;
        }
        if !key.is_arrow() {
            return out;
        }
        if down {
            if self.held.contains_key(&key) {
                return out;
            }
            if self.held.is_empty() {
                self.last_tick = Some(now);
            }
            match self.released.remove(&key) {
                Some((start, released)) if now.saturating_sub(released) <= REPRESS_MS => {
                    self.held.insert(key, start);
                }
                _ => {
                    self.held.insert(key, now);
                    let step = ((NUDGE_PX * self.scale).round() as i32).max(1);
                    let (dx, dy) = key.delta();
                    out.push(movement(dx * step, dy * step));
                }
            }
        } else if let Some(start) = self.held.remove(&key) {
            self.released.insert(key, (start, now));
            if self.held.is_empty() {
                self.last_tick = None;
                self.rest = (0., 0.);
            }
        }
        out
    }

    /// Advances the glide and the long press. The bool is whether more ticks are needed.
    pub fn tick(&mut self, now: u64) -> (Vec<Input>, bool) {
        let mut out = vec![];
        if let Some(pressed) = self.ok_down
            && !self.ok_long
            && now.saturating_sub(pressed) >= LONG_PRESS_MS
        {
            self.ok_long = true;
            click(&mut out, RIGHT_BUTTON);
        }
        if !self.held.is_empty() {
            let elapsed = now
                .saturating_sub(self.last_tick.unwrap_or(now))
                .min(MAX_STEP_MS);
            let dt = elapsed as f32 / 1000.;
            self.last_tick = Some(now);
            let (mut vx, mut vy) = (0., 0.);
            for (key, start) in &self.held {
                let speed = self.speed(now.saturating_sub(*start));
                let (dx, dy) = key.delta();
                vx += dx as f32 * speed;
                vy += dy as f32 * speed;
            }
            self.rest.0 += vx * dt;
            self.rest.1 += vy * dt;
            let (x, y) = (self.rest.0 as i32, self.rest.1 as i32);
            self.rest.0 -= x as f32;
            self.rest.1 -= y as f32;
            if x != 0 || y != 0 {
                out.push(movement(x, y));
            }
        }
        let more = !self.held.is_empty() || (self.ok_down.is_some() && !self.ok_long);
        (out, more)
    }

    /// Forgets held keys without clicking, as when the stream loses focus.
    pub fn reset(&mut self) {
        *self = Self {
            scale: self.scale,
            ..Self::default()
        };
    }

    fn speed(&self, held_ms: u64) -> f32 {
        if held_ms < GLIDE_AFTER_MS {
            return 0.;
        }
        let ramp = ((held_ms - GLIDE_AFTER_MS) as f32 / RAMP_MS as f32).min(1.);
        (START_PX_PER_S + (TOP_PX_PER_S - START_PX_PER_S) * ramp) * self.scale
    }
}

fn movement(x: i32, y: i32) -> Input {
    let clamp = |v: i32| v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    Input::MouseMove {
        i: clamp(x),
        j: clamp(y),
    }
}

fn click(out: &mut Vec<Input>, button: u8) {
    out.push(Input::MouseButton { button, down: true });
    out.push(Input::MouseButton {
        button,
        down: false,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moves(inputs: &[Input]) -> (i32, i32) {
        inputs.iter().fold((0, 0), |(x, y), input| match input {
            Input::MouseMove { i, j } => (x + i32::from(*i), y + i32::from(*j)),
            _ => (x, y),
        })
    }

    fn buttons(inputs: &[Input]) -> Vec<(u8, bool)> {
        inputs
            .iter()
            .filter_map(|input| match input {
                Input::MouseButton { button, down } => Some((*button, *down)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_tap_nudges_and_a_hold_glides_faster_and_faster() {
        let mut cursor = RemoteCursor::default();
        assert_eq!(moves(&cursor.press(RemoteKey::Right, true, 0)), (4, 0));
        // Nothing more before the glide starts.
        assert_eq!(moves(&cursor.tick(100).0), (0, 0));
        let mut early = 0;
        for now in (150..=450).step_by(10) {
            early += moves(&cursor.tick(now).0).0;
        }
        let mut late = 0;
        for now in (1500..=1800).step_by(10) {
            late += moves(&cursor.tick(now).0).0;
        }
        assert!(early > 60 && early < 200, "{early}");
        assert!(late > 400, "{late}");
        cursor.press(RemoteKey::Right, false, 1800);
        let (out, more) = cursor.tick(1810);
        assert!(out.is_empty() && !more);
    }

    #[test]
    fn an_ir_repeat_keeps_the_glide_speed() {
        let mut cursor = RemoteCursor::default();
        cursor.press(RemoteKey::Down, true, 0);
        cursor.tick(1000);
        cursor.press(RemoteKey::Down, false, 1000);
        // Pressed again 80 ms later: no new nudge, the glide goes on at its speed.
        assert!(cursor.press(RemoteKey::Down, true, 1080).is_empty());
        let (out, more) = cursor.tick(1130);
        assert!(more);
        assert!(moves(&out).1 > 30);
    }

    #[test]
    fn ok_clicks_on_release_and_a_long_ok_is_a_right_click() {
        let mut cursor = RemoteCursor::default();
        assert!(cursor.press(RemoteKey::Ok, true, 0).is_empty());
        let released = cursor.press(RemoteKey::Ok, false, 120);
        assert_eq!(buttons(&released), [(1, true), (1, false)]);
        cursor.press(RemoteKey::Ok, true, 1000);
        assert_eq!(buttons(&cursor.tick(1400).0), []);
        assert_eq!(buttons(&cursor.tick(1500).0), [(3, true), (3, false)]);
        assert_eq!(buttons(&cursor.press(RemoteKey::Ok, false, 1700)), []);
    }

    #[test]
    fn a_4k_stream_moves_twice_as_far() {
        let mut cursor = RemoteCursor::for_height(2160);
        assert_eq!(moves(&cursor.press(RemoteKey::Left, true, 0)), (-8, 0));
    }

    #[test]
    fn reset_forgets_held_keys_without_clicking() {
        let mut cursor = RemoteCursor::default();
        cursor.press(RemoteKey::Up, true, 0);
        cursor.press(RemoteKey::Ok, true, 0);
        cursor.reset();
        let (out, more) = cursor.tick(2000);
        assert!(out.is_empty() && !more);
        assert!(cursor.press(RemoteKey::Ok, false, 2100).is_empty());
    }

    #[test]
    fn red_opens_the_menu_and_back_goes_back() {
        assert_eq!(RemoteKey::Red.command(), Some(Command::Menu));
        assert_eq!(RemoteKey::Back.command(), Some(Command::Back));
        assert_eq!(RemoteKey::Ok.virtual_key(), Some(0x0d));
        assert_eq!(RemoteKey::Red.virtual_key(), None);
    }
}
