use anyhow::Result;
use rustylight_app::{Client, Input};
use sdl2::{
    GameControllerSubsystem,
    controller::{Axis, Button, GameController},
    sensor::SensorType,
};
use std::time::{Duration, Instant};

const MAX_PADS: usize = 16;
const RUMBLE_DURATION_MS: u32 = 30_000;

const BUTTONS: [(Button, u32); 21] = [
    (Button::DPadUp, 0x0001),
    (Button::DPadDown, 0x0002),
    (Button::DPadLeft, 0x0004),
    (Button::DPadRight, 0x0008),
    (Button::Start, 0x0010),
    (Button::Back, 0x0020),
    (Button::LeftStick, 0x0040),
    (Button::RightStick, 0x0080),
    (Button::LeftShoulder, 0x0100),
    (Button::RightShoulder, 0x0200),
    (Button::Guide, 0x0400),
    (Button::A, 0x1000),
    (Button::B, 0x2000),
    (Button::X, 0x4000),
    (Button::Y, 0x8000),
    (Button::Paddle1, 0x010000),
    (Button::Paddle2, 0x020000),
    (Button::Paddle3, 0x040000),
    (Button::Paddle4, 0x080000),
    (Button::Touchpad, 0x100000),
    (Button::Misc1, 0x200000),
];

struct Pad {
    device: GameController,
    motion: [Option<(Duration, Option<Instant>)>; 2],
    holding_start: Option<Instant>,
    /// A short Start press in gamepad-mouse mode is reported as held until then: a press and
    /// release in the same instant is shorter than any game's input poll.
    start_until: Option<Instant>,
    /// The battery report the host has, to send only changes.
    battery: Option<(u8, u8)>,
}

/// How often controller batteries are looked at; SDL reads them from the driver.
const BATTERY_PERIOD: Duration = Duration::from_secs(5);

/// SDL's coarse power level as a GameStream battery report (state, percent), as Moonlight
/// reports it. `None` when the driver does not know.
fn battery_report(level: sdl2::joystick::PowerLevel) -> Option<(u8, u8)> {
    use rustylight_app::battery::*;
    use sdl2::joystick::PowerLevel;
    Some(match level {
        PowerLevel::Unknown => return None,
        PowerLevel::Wired => (CHARGING, UNKNOWN_PERCENT),
        PowerLevel::Empty => (DISCHARGING, 5),
        PowerLevel::Low => (DISCHARGING, 20),
        PowerLevel::Medium => (DISCHARGING, 50),
        PowerLevel::Full => (DISCHARGING, 90),
    })
}

impl Pad {
    fn power_level(&self) -> sdl2::joystick::PowerLevel {
        // SAFETY: The controller is open, so its joystick exists for the instance id.
        let raw = unsafe {
            let joystick = sdl2::sys::SDL_JoystickFromInstanceID(self.device.instance_id() as i32);
            if joystick.is_null() {
                return sdl2::joystick::PowerLevel::Unknown;
            }
            sdl2::sys::SDL_JoystickCurrentPowerLevel(joystick)
        };
        sdl2::joystick::PowerLevel::from_ll(raw)
    }
}

/// What the user set for the controllers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadOptions {
    /// The first controller is always player one, even when none is plugged in.
    pub force_player_one: bool,
    /// Stick dead zone, percent of the full deflection.
    pub deadzone: u8,
    /// The first controller drives the mouse: Start toggles it.
    pub mouse: bool,
    /// Swap A/B and X/Y, for Nintendo layouts.
    pub nintendo: bool,
}

/// How long a short Start press in gamepad-mouse mode reaches the host.
const START_TAP: Duration = Duration::from_millis(60);

pub struct Pads {
    slots: [Option<Pad>; MAX_PADS],
    host: GameControllerSubsystem,
    settings: PadOptions,
    mouse_slot: Option<u8>,
    mouse_buttons: u8,
    last_motion: Instant,
    last_battery: Instant,
}

impl Pads {
    pub fn new(host: GameControllerSubsystem, settings: PadOptions) -> Result<Self> {
        let mut pads = Self {
            slots: std::array::from_fn(|_| None),
            host,
            settings,
            mouse_slot: None,
            mouse_buttons: 0,
            last_motion: Instant::now(),
            // The first pass reports the batteries at once.
            last_battery: Instant::now()
                .checked_sub(BATTERY_PERIOD)
                .unwrap_or_else(Instant::now),
        };
        pads.rescan()?;
        Ok(pads)
    }

    pub fn rescan(&mut self) -> Result<()> {
        for pad in &mut self.slots {
            if pad.as_ref().is_some_and(|entry| !entry.device.attached()) {
                *pad = None;
            }
        }
        let count = self.host.num_joysticks().map_err(anyhow::Error::msg)?;
        for index in 0..count {
            self.insert(index);
        }
        Ok(())
    }

    fn insert(&mut self, index: u32) -> Option<u8> {
        let slot = self.slots.iter().position(Option::is_none)?;
        if !self.host.is_game_controller(index) {
            return None;
        }
        let device = match self.host.open(index) {
            Ok(device) => device,
            Err(error) => {
                eprintln!("Геймпад недоступен: {error}");
                return None;
            }
        };
        if self.slot(device.instance_id()).is_some() {
            return None;
        }
        self.slots[slot] = Some(Pad {
            device,
            motion: [None; 2],
            holding_start: None,
            start_until: None,
            battery: None,
        });
        Some(slot as u8)
    }

    fn slot(&self, instance: u32) -> Option<u8> {
        self.slots
            .iter()
            .position(|pad| {
                pad.as_ref()
                    .is_some_and(|pad| pad.device.instance_id() == instance)
            })
            .map(|index| index as u8)
    }

    fn announce(&self, client: &Client, slot: u8) -> Result<()> {
        let arrival = self.slots[usize::from(slot)].as_ref().map_or_else(
            || Input::GamepadArrival {
                slot,
                kind: 1,
                capabilities: 0,
                supported_buttons: 0xf7ff,
            },
            |pad| pad.arrival(slot),
        );
        client.send(arrival)?;
        client.send(neutral(slot))
    }

    /// Announces every controller to a new session; their batteries follow on the next tick.
    pub fn announce_all(&mut self, client: &Client) -> Result<()> {
        for pad in self.slots.iter_mut().flatten() {
            pad.battery = None;
        }
        self.last_battery = Instant::now()
            .checked_sub(BATTERY_PERIOD)
            .unwrap_or_else(Instant::now);
        for (slot, pad) in self.slots.iter().enumerate() {
            if pad.is_some() || (slot == 0 && self.settings.force_player_one) {
                self.announce(client, slot as u8)?;
            }
        }
        Ok(())
    }

    pub fn added(&mut self, client: &Client, index: u32) -> Result<()> {
        if let Some(slot) = self.insert(index) {
            self.announce(client, slot)?;
        }
        Ok(())
    }

    pub fn removed(&mut self, client: &Client, instance: u32) -> Result<()> {
        if let Some(slot) = self.slot(instance) {
            if self.mouse_slot == Some(slot) {
                self.release_mouse(client)?;
                self.mouse_slot = None;
            }
            self.slots[usize::from(slot)] = None;
            if slot == 0 && self.settings.force_player_one {
                client.send(neutral(slot))?;
            } else {
                client.send(Input::GamepadSlotDisconnect(slot))?;
            }
        }
        Ok(())
    }

    pub fn release(&mut self, client: &Client) -> Result<()> {
        self.release_mouse(client)?;
        for (slot, pad) in self.slots.iter_mut().enumerate() {
            if let Some(pad) = pad {
                pad.holding_start = None;
                let slot = slot as u8;
                if pad.device.has_rumble() {
                    report_feedback(pad.device.set_rumble(0, 0, 0));
                }
                if pad.device.has_rumble_triggers() {
                    report_feedback(pad.device.set_rumble_triggers(0, 0, 0));
                }
                if pad.has_touchpad() {
                    client.send(Input::GamepadTouch {
                        slot,
                        action: 7,
                        finger: 0,
                        x: 0.0,
                        y: 0.0,
                        pressure: 0.0,
                    })?;
                }
                client.send(neutral(slot))?;
            }
        }
        Ok(())
    }

    pub fn state(&self, instance: u32) -> Option<Input> {
        let slot = self.slot(instance)?;
        self.state_for_slot(slot, false)
    }

    fn state_for_slot(&self, slot: u8, send_start: bool) -> Option<Input> {
        if self.mouse_slot == Some(slot) {
            return None;
        }
        let pad = self.slots[usize::from(slot)].as_ref()?;
        let limit = i32::from(self.settings.deadzone) * i32::from(i16::MAX) / 100;
        let stick = |axis| {
            let value = pad.device.axis(axis);
            if i32::from(value).abs() < limit {
                0
            } else {
                value
            }
        };
        let trigger =
            |axis| (i32::from(pad.device.axis(axis).max(0)) * 255 / i32::from(i16::MAX)) as u8;
        let mut buttons = BUTTONS
            .iter()
            .filter(|(button, _)| pad.device.button(*button))
            .map(|(_, flag)| flag)
            .fold(0, |mask, flag| mask | flag);
        if self.settings.mouse {
            buttons &= !0x10;
            if send_start || pad.start_until.is_some_and(|until| Instant::now() < until) {
                buttons |= 0x10;
            }
        }
        Some(Input::GamepadSlot {
            slot,
            buttons: if self.settings.nintendo {
                swapped_face_buttons(buttons)
            } else {
                buttons
            },
            lt: trigger(Axis::TriggerLeft),
            rt: trigger(Axis::TriggerRight),
            lx: stick(Axis::LeftX),
            ly: stick(Axis::LeftY).saturating_neg(),
            rx: stick(Axis::RightX),
            ry: stick(Axis::RightY).saturating_neg(),
        })
    }

    pub fn button(
        &mut self,
        client: &Client,
        instance: u32,
        button: Button,
        down: bool,
    ) -> Result<()> {
        let Some(slot) = self.slot(instance) else {
            return Ok(());
        };
        if self.settings.mouse && button == Button::Start {
            let pad = self.slots[usize::from(slot)]
                .as_mut()
                .expect("controller slot");
            if down {
                pad.holding_start = Some(Instant::now());
            } else if let Some(start) = pad.holding_start.take() {
                if start.elapsed() >= Duration::from_millis(700) {
                    self.release_mouse(client)?;
                    self.mouse_slot = (self.mouse_slot != Some(slot)).then_some(slot);
                    client.send(neutral(slot))?;
                } else if let Some(press) = self.state_for_slot(slot, true) {
                    client.send(press)?;
                    // Released by `tick_mouse` once the hold has passed.
                    if let Some(pad) = self.slots[usize::from(slot)].as_mut() {
                        pad.start_until = Some(Instant::now() + START_TAP);
                    }
                }
            }
            return Ok(());
        }
        if self.mouse_slot == Some(slot) {
            match button {
                Button::A | Button::B | Button::X => {
                    let button = match button {
                        Button::A => 1,
                        Button::X => 2,
                        _ => 3,
                    };
                    let mask = 1 << (button - 1);
                    if (self.mouse_buttons & mask != 0) != down {
                        self.mouse_buttons ^= mask;
                        client.send(Input::MouseButton { button, down })?;
                    }
                }
                Button::DPadUp | Button::DPadDown if down => {
                    client.send(Input::Scroll(if button == Button::DPadUp {
                        120
                    } else {
                        -120
                    }))?;
                }
                _ => {}
            }
        } else if let Some(state) = self.state_for_slot(slot, false) {
            client.send(state)?;
        }
        Ok(())
    }

    /// Reports controller batteries that changed since the host last heard, every few seconds.
    pub fn tick_battery(&mut self, client: &Client) -> Result<()> {
        if self.last_battery.elapsed() < BATTERY_PERIOD {
            return Ok(());
        }
        self.last_battery = Instant::now();
        for (slot, pad) in self.slots.iter_mut().enumerate() {
            let Some(pad) = pad else { continue };
            let report = battery_report(pad.power_level());
            if report.is_some() && report != pad.battery {
                pad.battery = report;
                if let Some((state, percent)) = report {
                    client.send(Input::GamepadBattery {
                        slot: slot as u8,
                        state,
                        percent,
                    })?;
                }
            }
        }
        Ok(())
    }

    /// Whether [`Self::tick_mouse`] has work on a short cadence: a stick that moves the mouse,
    /// or a Start press waiting to be released.
    pub fn needs_ticks(&self) -> bool {
        self.mouse_slot.is_some()
            || self
                .slots
                .iter()
                .flatten()
                .any(|pad| pad.start_until.is_some())
    }

    pub fn tick_mouse(&mut self, client: &Client) -> Result<()> {
        let now = Instant::now();
        for slot in 0..MAX_PADS {
            let Some(pad) = self.slots[slot].as_mut() else {
                continue;
            };
            if pad.start_until.is_some_and(|until| now >= until) {
                pad.start_until = None;
                let slot = slot as u8;
                if let Some(release) = self.state_for_slot(slot, false) {
                    client.send(release)?;
                }
            }
        }
        let Some(pad) = self
            .mouse_slot
            .and_then(|slot| self.slots[usize::from(slot)].as_ref())
        else {
            return Ok(());
        };
        if self.last_motion.elapsed() < Duration::from_millis(12) {
            return Ok(());
        }
        self.last_motion = Instant::now();
        let speed = |axis| {
            let value = f32::from(pad.device.axis(axis)) / f32::from(i16::MAX);
            let magnitude = ((value.abs() - 0.15) / 0.85).max(0.0);
            (20.0 * value.signum() * magnitude * magnitude) as i16
        };
        let (i, j) = (speed(Axis::LeftX), speed(Axis::LeftY));
        if i != 0 || j != 0 {
            client.send(Input::MouseMove { i, j })?;
        }
        Ok(())
    }

    fn release_mouse(&mut self, client: &Client) -> Result<()> {
        let buttons = std::mem::take(&mut self.mouse_buttons);
        for button in 1..=3 {
            if buttons & (1 << (button - 1)) != 0 {
                client.send(Input::MouseButton {
                    button,
                    down: false,
                })?;
            }
        }
        Ok(())
    }

    pub fn touch(
        &self,
        instance: u32,
        action: u8,
        finger: u32,
        position: [f32; 3],
    ) -> Option<Input> {
        let slot = self.slot(instance)?;
        let [x, y, pressure] = position.map(|value| value.clamp(0.0, 1.0));
        Some(Input::GamepadTouch {
            slot,
            action,
            finger,
            x,
            y,
            pressure,
        })
    }

    pub fn motion(&mut self, instance: u32, sensor: SensorType, data: [f32; 3]) -> Option<Input> {
        let slot = self.slot(instance)?;
        let pad = self.slots[usize::from(slot)].as_mut()?;
        let index = sensor_index(sensor)?;
        let (interval, when) = pad.motion[index].as_mut()?;
        if when.is_some_and(|time| time.elapsed() < *interval) {
            return None;
        }
        *when = Some(Instant::now());
        let axes = if sensor == SensorType::Gyroscope {
            data.map(f32::to_degrees)
        } else {
            data
        };
        Some(Input::GamepadMotion {
            slot,
            sensor: (index + 1) as u8,
            axes,
        })
    }

    pub fn rumble(&mut self, slot: u8, low: u16, high: u16) {
        if let Some(pad) = self
            .slots
            .get_mut(usize::from(slot))
            .and_then(Option::as_mut)
            && pad.device.has_rumble()
        {
            report_feedback(pad.device.set_rumble(low, high, RUMBLE_DURATION_MS));
        }
    }

    pub fn rumble_triggers(&mut self, slot: u8, left: u16, right: u16) {
        if let Some(pad) = self
            .slots
            .get_mut(usize::from(slot))
            .and_then(Option::as_mut)
            && pad.device.has_rumble_triggers()
        {
            report_feedback(
                pad.device
                    .set_rumble_triggers(left, right, RUMBLE_DURATION_MS),
            );
        }
    }

    pub fn led(&mut self, slot: u8, red: u8, green: u8, blue: u8) {
        if let Some(pad) = self
            .slots
            .get_mut(usize::from(slot))
            .and_then(Option::as_mut)
            && pad.device.has_led()
        {
            report_feedback(pad.device.set_led(red, green, blue));
        }
    }

    pub fn request_motion(&mut self, slot: u8, sensor: u8, rate_hz: u16) {
        let Some(pad) = self
            .slots
            .get_mut(usize::from(slot))
            .and_then(Option::as_mut)
        else {
            return;
        };
        let sensor = match sensor {
            1 => SensorType::Accelerometer,
            2 => SensorType::Gyroscope,
            _ => return,
        };
        pad.request_motion(sensor, rate_hz);
    }

    pub fn stop_feedback(&mut self) {
        self.mouse_buttons = 0;
        self.mouse_slot = None;
        for pad in self.slots.iter_mut().flatten() {
            pad.holding_start = None;
            if pad.device.has_rumble() {
                report_feedback(pad.device.set_rumble(0, 0, 0));
            }
            if pad.device.has_rumble_triggers() {
                report_feedback(pad.device.set_rumble_triggers(0, 0, 0));
            }
            pad.request_motion(SensorType::Accelerometer, 0);
            pad.request_motion(SensorType::Gyroscope, 0);
        }
    }
}

impl Pad {
    fn has_touchpad(&self) -> bool {
        self.device.vendor_id() == Some(0x054c)
            && self
                .device
                .mapping()
                .split(',')
                .any(|item| item.starts_with("touchpad:"))
    }

    fn arrival(&self, slot: u8) -> Input {
        let kind = match self.device.vendor_id() {
            Some(0x045e) => 1,
            Some(0x054c) => 2,
            Some(0x057e) => 3,
            _ => 0,
        };
        let mapping = self.device.mapping();
        let mapped = |button: Button| {
            let name = button.string();
            mapping
                .split(',')
                .any(|item| item.split_once(':').is_some_and(|(key, _)| key == name))
        };
        let supported_buttons = BUTTONS
            .iter()
            .filter(|(button, _)| mapped(*button))
            .map(|(_, flag)| flag)
            .fold(0, |mask, flag| mask | flag);
        let capabilities = 1
            | (u16::from(self.device.has_rumble()) << 1)
            | (u16::from(self.device.has_rumble_triggers()) << 2)
            | (u16::from(self.has_touchpad()) << 3)
            | (u16::from(self.device.has_sensor(SensorType::Accelerometer)) << 4)
            | (u16::from(self.device.has_sensor(SensorType::Gyroscope)) << 5)
            | (u16::from(self.device.has_led()) << 7);
        Input::GamepadArrival {
            slot,
            kind,
            capabilities,
            supported_buttons,
        }
    }

    fn request_motion(&mut self, sensor: SensorType, rate_hz: u16) {
        if let Some(index) = sensor_index(sensor)
            && self.device.has_sensor(sensor)
        {
            let enabled = rate_hz > 0;
            if let Err(error) = self.device.sensor_set_enabled(sensor, enabled) {
                eprintln!("Датчик геймпада недоступен: {error}");
                return;
            }
            self.motion[index] = enabled.then(|| {
                (
                    Duration::from_secs_f64(1.0 / f64::from(rate_hz.min(250))),
                    None,
                )
            });
        }
    }
}

impl Drop for Pads {
    fn drop(&mut self) {
        self.stop_feedback();
    }
}

fn neutral(slot: u8) -> Input {
    Input::GamepadSlot {
        slot,
        buttons: 0,
        lt: 0,
        rt: 0,
        lx: 0,
        ly: 0,
        rx: 0,
        ry: 0,
    }
}

fn sensor_index(sensor: SensorType) -> Option<usize> {
    match sensor {
        SensorType::Accelerometer => Some(0),
        SensorType::Gyroscope => Some(1),
        _ => None,
    }
}

fn report_feedback(result: Result<(), sdl2::IntegerOrSdlError>) {
    if let Err(error) = result {
        eprintln!("Обратная связь геймпада недоступна: {error}");
    }
}

fn swapped_face_buttons(buttons: u32) -> u32 {
    (buttons & !0xf000) | ((buttons & 0x5000) << 1) | ((buttons & 0xa000) >> 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nintendo_layout_only_swaps_face_buttons() {
        assert_eq!(swapped_face_buttons(0x114001), 0x118001);
        assert_eq!(swapped_face_buttons(0xf000), 0xf000);
    }
}
