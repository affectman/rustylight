use crate::{Input, Pen};
use anyhow::{Result, ensure};
use std::collections::BTreeSet;

pub(crate) struct Message {
    pub kind: u16,
    pub payload: Vec<u8>,
}

impl Message {
    pub fn command(kind: u16) -> Self {
        Self {
            kind,
            payload: Vec::new(),
        }
    }
    fn input(kind: u32, data: &[u8]) -> Self {
        let mut payload = Vec::with_capacity(8 + data.len());
        payload.extend(((4 + data.len()) as u32).to_be_bytes());
        payload.extend(kind.to_le_bytes());
        payload.extend(data);
        Self {
            kind: 0x0206,
            payload,
        }
    }
    fn key(code: u8, down: bool) -> Self {
        Self::input(if down { 3 } else { 4 }, &[0, code, 0x80, 0, 0, 0])
    }
    fn button(button: u8, down: bool) -> Self {
        Self::input(if down { 8 } else { 9 }, &[button])
    }

    fn pen(report: Pen) -> Self {
        let mut data = [0; 28];
        data[..3].copy_from_slice(&[report.action, report.tool, report.buttons]);
        put_floats(&mut data[4..16], [report.x, report.y, report.pressure]);
        data[16..18].copy_from_slice(&report.rotation.to_le_bytes());
        data[18] = report.tilt;
        data[20..24].copy_from_slice(&report.major.to_le_bytes());
        data[24..28].copy_from_slice(&report.minor.to_le_bytes());
        Self::input(0x55000003, &data)
    }

    fn touch(action: u8, pointer: u32, coordinates: [f32; 3]) -> Self {
        let mut data = [0; 28];
        data[0] = action;
        data[2..4].copy_from_slice(&u16::MAX.to_le_bytes());
        data[4..8].copy_from_slice(&pointer.to_le_bytes());
        put_floats(&mut data[8..20], coordinates);
        Self::input(0x55000002, &data)
    }
}

fn stroke(c: char) -> Option<(u8, bool)> {
    if c.is_ascii_alphabetic() {
        return Some((c.to_ascii_uppercase() as u8, c.is_ascii_uppercase()));
    }
    if c.is_ascii_digit() {
        return Some((c as u8, false));
    }
    let (key, shift) = match c {
        ' ' => (0x20, false),
        '\n' | '\r' => (0x0d, false),
        '\t' => (9, false),
        '\u{8}' => (8, false),
        '-' | '_' => (0xbd, c == '_'),
        '=' | '+' => (0xbb, c == '+'),
        '[' | '{' => (0xdb, c == '{'),
        ']' | '}' => (0xdd, c == '}'),
        '\\' | '|' => (0xdc, c == '|'),
        ';' | ':' => (0xba, c == ':'),
        '\'' | '"' => (0xde, c == '"'),
        ',' | '<' => (0xbc, c == '<'),
        '.' | '>' => (0xbe, c == '>'),
        '/' | '?' => (0xbf, c == '?'),
        '`' | '~' => (0xc0, c == '~'),
        c => (b'0' + ")!@#$%^&*(".find(c)? as u8, true),
    };
    Some((key, shift))
}

pub(crate) fn validate(event: &Input) -> Result<()> {
    match event {
        Input::Key { code, .. } => ensure!(*code <= 255, "unsupported virtual key"),
        Input::MouseButton { button, .. } => {
            ensure!((1..=5).contains(button), "unsupported mouse button")
        }
        Input::MouseAbsolute {
            x,
            y,
            width,
            height,
        } => ensure!(
            *width > 1 && *height > 1 && (0..*width).contains(x) && (0..*height).contains(y),
            "absolute mouse position outside the reference area"
        ),
        Input::GamepadSlot { slot, .. }
        | Input::GamepadArrival { slot, .. }
        | Input::GamepadSlotDisconnect(slot) => {
            ensure!(*slot < MAX_GAMEPADS, "unsupported controller slot")
        }
        Input::GamepadBattery {
            slot,
            state,
            percent,
        } => ensure!(
            *slot < MAX_GAMEPADS
                && *state <= crate::battery::FULL
                && (*percent <= 100 || *percent == crate::battery::UNKNOWN_PERCENT),
            "invalid controller battery report"
        ),
        Input::GamepadMotion { slot, sensor, axes } => ensure!(
            *slot < MAX_GAMEPADS
                && matches!(sensor, 1 | 2)
                && axes.iter().all(|axis| axis.is_finite()),
            "invalid controller motion report"
        ),
        Input::GamepadTouch {
            slot,
            action,
            x,
            y,
            pressure,
            ..
        } => ensure!(
            *slot < MAX_GAMEPADS && touch_is_valid(*action, *x, *y, *pressure),
            "invalid controller touch report"
        ),
        Input::Touch {
            action,
            x,
            y,
            pressure,
            ..
        } => ensure!(
            touch_is_valid(*action, *x, *y, *pressure),
            "invalid touchscreen report"
        ),
        Input::Pen(report) => ensure!(
            report.action <= 7
                && report.tool <= 2
                && report.buttons <= 7
                && (report.rotation < 360 || report.rotation == u16::MAX)
                && (report.tilt <= 90 || report.tilt == u8::MAX)
                && [
                    report.x,
                    report.y,
                    report.pressure,
                    report.major,
                    report.minor
                ]
                .into_iter()
                .all(|value| (0.0..=1.0).contains(&value)),
            "invalid pen report"
        ),
        Input::Text(text) => ensure!(
            text.len() <= 256 && text.chars().all(|c| stroke(c).is_some()),
            "host text input requires up to 256 US-layout ASCII characters"
        ),
        Input::Utf8Text(text) => ensure!(
            text.len() <= 256 && !text.contains('\0'),
            "host text input requires up to 256 UTF-8 bytes without NUL"
        ),
        _ => {}
    }
    Ok(())
}

const MAX_GAMEPADS: u8 = 16;

fn touch_is_valid(action: u8, x: f32, y: f32, pressure: f32) -> bool {
    matches!(action, 1..=4 | 7)
        && [x, y, pressure]
            .into_iter()
            .all(|value| (0.0..=1.0).contains(&value))
}

#[derive(Default)]
pub(crate) struct InputState {
    keys: BTreeSet<u8>,
    buttons: BTreeSet<u8>,
    gamepads: u16,
    pen_active: bool,
    touches: BTreeSet<u32>,
}

impl InputState {
    pub fn encode(&mut self, event: Input, out: &mut Vec<Message>) {
        match event {
            Input::Key { code, down } => {
                let code = code as u8;
                if down {
                    self.keys.insert(code);
                } else {
                    self.keys.remove(&code);
                }
                out.push(Message::key(code, down));
            }
            Input::MouseButton { button, down } => {
                if down {
                    self.buttons.insert(button);
                } else {
                    self.buttons.remove(&button);
                }
                out.push(Message::button(button, down));
            }
            Input::MouseMove { i, j } => {
                let mut payload = [0; 4];
                payload[..2].copy_from_slice(&i.to_be_bytes());
                payload[2..].copy_from_slice(&j.to_be_bytes());
                out.push(Message::input(7, &payload));
            }
            Input::MouseAbsolute {
                x,
                y,
                width,
                height,
            } => {
                let mut payload = [0; 10];
                payload[..2].copy_from_slice(&x.to_be_bytes());
                payload[2..4].copy_from_slice(&y.to_be_bytes());
                payload[6..8].copy_from_slice(&(width - 1).to_be_bytes());
                payload[8..].copy_from_slice(&(height - 1).to_be_bytes());
                out.push(Message::input(5, &payload));
            }
            Input::Scroll(n) => {
                let mut payload = [0; 6];
                payload[..2].copy_from_slice(&n.to_be_bytes());
                payload[2..4].copy_from_slice(&n.to_be_bytes());
                out.push(Message::input(10, &payload));
            }
            Input::ScrollHorizontal(n) => out.push(Message::input(0x55000001, &n.to_be_bytes())),
            Input::Text(text) => {
                // This host version accepts virtual keys; only use the documented US layout.
                let shift_held = self
                    .keys
                    .iter()
                    .any(|key| matches!(key, 0x10 | 0xa0 | 0xa1));
                for (code, shift) in text.chars().filter_map(stroke) {
                    if shift && !shift_held {
                        out.push(Message::key(0x10, true));
                    }
                    out.push(Message::key(code, true));
                    out.push(Message::key(code, false));
                    if shift && !shift_held {
                        out.push(Message::key(0x10, false));
                    }
                }
            }
            Input::Utf8Text(text) => {
                let mut remaining = text.as_str();
                while !remaining.is_empty() {
                    let end = remaining.floor_char_boundary(32);
                    let (chunk, rest) = remaining.split_at(end);
                    out.push(Message::input(0x17, chunk.as_bytes()));
                    remaining = rest;
                }
            }
            Input::Touch {
                action,
                pointer,
                x,
                y,
                pressure,
            } => {
                match action {
                    1 => {
                        self.touches.insert(pointer);
                    }
                    2 | 4 => {
                        self.touches.remove(&pointer);
                    }
                    7 => self.touches.clear(),
                    _ => (),
                }
                out.push(Message::touch(action, pointer, [x, y, pressure]));
            }
            Input::Pen(report) => {
                match report.action {
                    4 | 6 | 7 => self.pen_active = false,
                    5 => (),
                    _ => self.pen_active = true,
                }
                out.push(Message::pen(report));
            }
            event @ (Input::GamepadArrival { .. }
            | Input::GamepadBattery { .. }
            | Input::GamepadMotion { .. }
            | Input::GamepadTouch { .. }
            | Input::Gamepad { .. }
            | Input::GamepadSlot { .. }
            | Input::GamepadDisconnect
            | Input::GamepadSlotDisconnect(_)) => self.encode_gamepad(event, out),
            Input::Reset => {
                self.release_keys_and_buttons(out);
                for slot in 0..MAX_GAMEPADS {
                    self.encode(Input::GamepadSlotDisconnect(slot), out);
                }
            }
            Input::ReleaseKeysAndButtons => self.release_keys_and_buttons(out),
            Input::Idr => out.push(Message::command(0x0302)),
        }
    }

    /// Controller input: arrival and state per slot, battery, motion and the touchpad.
    fn encode_gamepad(&mut self, event: Input, out: &mut Vec<Message>) {
        match event {
            Input::GamepadArrival {
                slot,
                kind,
                capabilities,
                supported_buttons,
            } => {
                self.gamepads |= 1 << slot;
                let mut data = [0; 8];
                data[0] = slot;
                data[1] = kind;
                data[2..4].copy_from_slice(&capabilities.to_le_bytes());
                data[4..].copy_from_slice(&supported_buttons.to_le_bytes());
                out.push(Message::input(0x55000004, &data));
            }
            Input::GamepadBattery {
                slot,
                state,
                percent,
            } => {
                // SS_CONTROLLER_BATTERY: controller, state, percentage, one reserved byte.
                if self.gamepads & (1 << slot) != 0 {
                    out.push(Message::input(0x55000007, &[slot, state, percent, 0]));
                }
            }
            Input::GamepadMotion { slot, sensor, axes } => {
                if self.gamepads & (1 << slot) != 0 {
                    let mut data = [0; 16];
                    data[0] = slot;
                    data[1] = sensor;
                    put_floats(&mut data[4..], axes);
                    out.push(Message::input(0x55000006, &data));
                }
            }
            Input::GamepadTouch {
                slot,
                action,
                finger,
                x,
                y,
                pressure,
            } => {
                if self.gamepads & (1 << slot) != 0 {
                    let mut data = [0; 20];
                    data[0] = slot;
                    data[1] = action;
                    data[4..8].copy_from_slice(&finger.to_le_bytes());
                    put_floats(&mut data[8..], [x, y, pressure]);
                    out.push(Message::input(0x55000005, &data));
                }
            }
            Input::Gamepad {
                buttons,
                lt,
                rt,
                lx,
                ly,
                rx,
                ry,
            } => self.encode(
                Input::GamepadSlot {
                    slot: 0,
                    buttons,
                    lt,
                    rt,
                    lx,
                    ly,
                    rx,
                    ry,
                },
                out,
            ),
            Input::GamepadSlot {
                slot,
                buttons,
                lt,
                rt,
                lx,
                ly,
                rx,
                ry,
            } => {
                if self.gamepads & (1 << slot) == 0 {
                    self.encode(
                        Input::GamepadArrival {
                            slot,
                            kind: 1,
                            capabilities: 0,
                            supported_buttons: 0xffff,
                        },
                        out,
                    );
                }
                let mut data = gamepad_header(slot, self.gamepads);
                data[8..10].copy_from_slice(&(buttons as u16).to_le_bytes());
                data[22..24].copy_from_slice(&((buttons >> 16) as u16).to_le_bytes());
                data[10] = lt;
                data[11] = rt;
                for (i, v) in [lx, ly, rx, ry].iter().enumerate() {
                    data[12 + i * 2..14 + i * 2].copy_from_slice(&v.to_le_bytes());
                }
                out.push(Message::input(12, &data));
            }
            Input::GamepadDisconnect => self.encode(Input::GamepadSlotDisconnect(0), out),
            Input::GamepadSlotDisconnect(slot) => {
                if self.gamepads & (1 << slot) != 0 {
                    self.gamepads &= !(1 << slot);
                    out.push(Message::input(12, &gamepad_header(slot, self.gamepads)));
                }
            }
            _ => unreachable!("encode routes only controller input here"),
        }
    }

    fn release_keys_and_buttons(&mut self, out: &mut Vec<Message>) {
        for key in std::mem::take(&mut self.keys) {
            out.push(Message::key(key, false));
        }
        for button in std::mem::take(&mut self.buttons) {
            out.push(Message::button(button, false));
        }
        if std::mem::take(&mut self.pen_active) {
            out.push(Message::pen(Pen {
                action: 7,
                tool: 0,
                buttons: 0,
                x: 0.0,
                y: 0.0,
                pressure: 0.0,
                major: 0.0,
                minor: 0.0,
                rotation: u16::MAX,
                tilt: u8::MAX,
            }));
        }
        if !self.touches.is_empty() {
            self.touches.clear();
            out.push(Message::touch(7, 0, [0.0; 3]));
        }
    }
}

fn put_floats(bytes: &mut [u8], axes: [f32; 3]) {
    for (destination, value) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(axes) {
        *destination = value.to_le_bytes();
    }
}

fn gamepad_header(slot: u8, gamepads: u16) -> [u8; 26] {
    let mut buf = [0; 26];
    buf[..2].copy_from_slice(&0x1au16.to_le_bytes());
    buf[2] = slot;
    buf[4..6].copy_from_slice(&gamepads.to_le_bytes());
    buf[6..8].copy_from_slice(&0x14u16.to_le_bytes());
    buf[20..22].copy_from_slice(&0x9cu16.to_le_bytes());
    buf[24..].copy_from_slice(&0x55u16.to_le_bytes());
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_cancels_remaining_touch_after_another_finger_is_released() {
        let mut state = InputState::default();
        let mut events = Vec::new();
        for (action, pointer) in [(1, 10), (1, 20), (2, 10)] {
            state.encode(
                Input::Touch {
                    action,
                    pointer,
                    x: 0.5,
                    y: 0.5,
                    pressure: 0.5,
                },
                &mut events,
            );
        }
        events.clear();
        state.encode(Input::ReleaseKeysAndButtons, &mut events);
        state.encode(Input::Reset, &mut events);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].payload[4..9], [2, 0, 0, 85, 7]);
    }

    #[test]
    fn pen_uses_the_standard_wire_layout_and_reset_cancels_an_active_tool() {
        let report = crate::Pen {
            action: 1,
            tool: 2,
            buttons: 3,
            x: 0.25,
            y: 0.5,
            pressure: 0.75,
            major: 0.125,
            minor: 0.0625,
            rotation: 270,
            tilt: 45,
        };
        let mut state = InputState::default();
        let mut events = Vec::new();
        assert!(validate(&Input::Pen(report)).is_ok());
        state.encode(Input::Pen(report), &mut events);
        state.encode(Input::Reset, &mut events);
        state.encode(Input::Reset, &mut events);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, 0x0206);
        assert_eq!(
            events[0].payload,
            [
                0, 0, 0, 32, 3, 0, 0, 85, 1, 2, 3, 0, 0, 0, 128, 62, 0, 0, 0, 63, 0, 0, 64, 63, 14,
                1, 45, 0, 0, 0, 0, 62, 0, 0, 128, 61,
            ]
        );
        assert_eq!(events[1].payload[8], 7);
        assert!(
            validate(&Input::Pen(crate::Pen {
                x: f32::NAN,
                ..report
            }))
            .is_err()
        );
        assert!(validate(&Input::Pen(crate::Pen { tilt: 91, ..report })).is_err());
    }
    #[test]
    fn absolute_pointer_and_horizontal_scroll_use_standard_wire_coordinates() {
        let mut state = InputState::default();
        let mut events = Vec::new();
        state.encode(
            Input::MouseAbsolute {
                x: 319,
                y: 239,
                width: 320,
                height: 240,
            },
            &mut events,
        );
        state.encode(Input::ScrollHorizontal(-120), &mut events);
        assert_eq!(
            events[0].payload,
            [0, 0, 0, 14, 5, 0, 0, 0, 1, 63, 0, 239, 0, 0, 1, 63, 0, 239]
        );
        assert_eq!(events[1].payload, [0, 0, 0, 6, 1, 0, 0, 85, 255, 136]);
        assert!(
            validate(&Input::MouseAbsolute {
                x: 320,
                y: 239,
                width: 320,
                height: 240
            })
            .is_err()
        );
    }

    #[test]
    fn controller_disconnect_preserves_other_slots_and_legacy_slot_zero() {
        let mut state = InputState::default();
        let mut events = Vec::new();
        let pad = |slot| Input::GamepadSlot {
            slot,
            buttons: 0x10040,
            lt: 1,
            rt: 2,
            lx: 9,
            ly: -5,
            rx: 0,
            ry: 0,
        };
        state.encode(pad(0), &mut events);
        state.encode(pad(15), &mut events);
        assert_eq!(&events[0].payload[8..], &[0, 1, 0, 0, 255, 255, 0, 0]);
        assert_eq!(
            &events[1].payload[8..],
            &[
                26, 0, 0, 0, 1, 0, 20, 0, 64, 0, 1, 2, 9, 0, 251, 255, 0, 0, 0, 0, 156, 0, 1, 0,
                85, 0
            ]
        );
        assert_eq!(events[2].payload[8], 15);
        assert_eq!(&events[3].payload[10..14], &[15, 0, 1, 128]);
        events.clear();
        state.encode(Input::GamepadSlotDisconnect(15), &mut events);
        state.encode(pad(0), &mut events);
        assert_eq!(events.len(), 2);
        assert_eq!(&events[0].payload[10..14], &[15, 0, 1, 0]);
        assert_eq!(&events[1].payload[10..14], &[0, 0, 1, 0]);
        assert!(validate(&pad(16)).is_err());
    }

    #[test]
    fn unicode_packets_always_end_at_a_character_boundary() {
        let mut state = InputState::default();
        let mut events = Vec::new();
        let text = format!("{}🦀ё", "x".repeat(31));
        state.encode(Input::Utf8Text(text), &mut events);
        assert_eq!(&events[0].payload[..8], &[0, 0, 0, 35, 23, 0, 0, 0]);
        assert_eq!(&events[0].payload[8..], &[b'x'; 31]);
        assert_eq!(&events[1].payload[8..], "🦀ё".as_bytes());
    }

    #[test]
    fn release_keys_leaves_connected_controller_in_its_slot() {
        let mut state = InputState::default();
        let mut events = Vec::new();
        state.encode(
            Input::GamepadSlot {
                slot: 1,
                buttons: 1,
                lt: 0,
                rt: 0,
                lx: 0,
                ly: 0,
                rx: 0,
                ry: 0,
            },
            &mut events,
        );
        state.encode(
            Input::Key {
                code: 13,
                down: true,
            },
            &mut events,
        );
        events.clear();
        state.encode(Input::ReleaseKeysAndButtons, &mut events);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].payload[4], 4);
        events.clear();
        state.encode(Input::Reset, &mut events);
        assert_eq!(&events[0].payload[10..14], &[1, 0, 0, 0]);
    }

    #[test]
    fn special_controller_inputs_preserve_capabilities_and_float_axes() {
        let mut state = InputState::default();
        let mut events = Vec::new();
        state.encode(
            Input::GamepadArrival {
                slot: 2,
                kind: 2,
                capabilities: 0x2a,
                supported_buttons: 0x10001,
            },
            &mut events,
        );
        state.encode(
            Input::GamepadMotion {
                slot: 2,
                sensor: 2,
                axes: [-90.0, 36.0, 0.5],
            },
            &mut events,
        );
        state.encode(
            Input::GamepadTouch {
                slot: 2,
                action: 1,
                finger: 14,
                x: 0.5,
                y: 0.25,
                pressure: 1.0,
            },
            &mut events,
        );
        state.encode(
            Input::GamepadSlot {
                slot: 2,
                buttons: 1,
                lt: 0,
                rt: 0,
                lx: 0,
                ly: 0,
                rx: 0,
                ry: 0,
            },
            &mut events,
        );
        assert_eq!(events.len(), 4);
        assert_eq!(
            events[0].payload,
            [0, 0, 0, 12, 4, 0, 0, 85, 2, 2, 42, 0, 1, 0, 1, 0]
        );
        assert_eq!(&events[1].payload[8..16], &[2, 2, 0, 0, 0, 0, 180, 194]);
        assert_eq!(
            &events[2].payload[8..20],
            &[2, 1, 0, 0, 14, 0, 0, 0, 0, 0, 0, 63]
        );
        assert_eq!(&events[3].payload[10..14], &[2, 0, 4, 0]);
        assert!(
            validate(&Input::GamepadMotion {
                slot: 2,
                sensor: 2,
                axes: [f32::NAN, 0.0, 0.0]
            })
            .is_err()
        );
    }

    #[test]
    fn battery_reports_follow_the_controller_arrival() {
        use crate::battery::{CHARGING, DISCHARGING, UNKNOWN_PERCENT};
        let mut state = InputState::default();
        let mut events = Vec::new();
        let report = || Input::GamepadBattery {
            slot: 1,
            state: DISCHARGING,
            percent: 20,
        };
        // An unannounced slot has no virtual pad on the host to report for.
        state.encode(report(), &mut events);
        assert!(events.is_empty());
        state.encode(
            Input::GamepadArrival {
                slot: 1,
                kind: 1,
                capabilities: 0,
                supported_buttons: 0xf7ff,
            },
            &mut events,
        );
        events.clear();
        state.encode(report(), &mut events);
        // Length 8, magic 0x55000007 little-endian, controller, state, percentage, reserved.
        assert_eq!(events[0].payload, [0, 0, 0, 8, 7, 0, 0, 85, 1, 2, 20, 0]);
        assert!(
            validate(&Input::GamepadBattery {
                slot: 1,
                state: CHARGING,
                percent: UNKNOWN_PERCENT
            })
            .is_ok()
        );
        for (state, percent) in [(6, 50), (DISCHARGING, 101)] {
            assert!(
                validate(&Input::GamepadBattery {
                    slot: 1,
                    state,
                    percent
                })
                .is_err()
            );
        }
    }

    #[test]
    fn direct_touch_preserves_its_pointer_id_and_unknown_rotation() {
        let mut state = InputState::default();
        let mut events = Vec::new();
        state.encode(
            Input::Touch {
                action: 1,
                pointer: 100,
                x: 0.5,
                y: 0.25,
                pressure: 1.0,
            },
            &mut events,
        );
        assert_eq!(
            &events[0].payload[..20],
            &[
                0, 0, 0, 32, 2, 0, 0, 85, 1, 0, 255, 255, 100, 0, 0, 0, 0, 0, 0, 63
            ]
        );
        assert!(
            validate(&Input::Touch {
                action: 1,
                pointer: 0,
                x: -0.1,
                y: 0.5,
                pressure: 0.0
            })
            .is_err()
        );
    }

    #[test]
    fn focus_loss_releases_pressed_controls_once() {
        let mut state = InputState::default();
        let mut events = vec![];
        state.encode(
            Input::Key {
                code: 65,
                down: true,
            },
            &mut events,
        );
        assert_eq!(
            events[0].payload,
            [0, 0, 0, 10, 3, 0, 0, 0, 0, 65, 128, 0, 0, 0]
        );
        state.encode(
            Input::MouseButton {
                button: 3,
                down: true,
            },
            &mut events,
        );
        events.clear();
        state.encode(Input::Reset, &mut events);
        assert_eq!(events[0].payload[4], 4);
        assert_eq!(events[1].payload[4], 9);
        events.clear();
        state.encode(Input::Reset, &mut events);
        assert!(events.is_empty());
    }
}
