//! JNI conversions from Kotlin input records to the shared transport input.
//!
//! Unlike every other JNI call, input does not go through the session executor that owns the
//! client: the UI and controller threads send it themselves (`SessionModel.sendInput`), so a key
//! press does not wait while the executor pumps media. They reach the stream through the
//! [`InputSender`] `lib.rs` attaches after each connect.
use super::boundary;
use anyhow::{Context, Result, ensure};
use jni::{
    EnvUnowned,
    objects::{JObject, JString},
    sys::{jboolean, jfloat, jint},
};
use rustylight_app::{Input, InputSender, Pen};
use std::sync::{Mutex, MutexGuard, PoisonError};

struct Direct {
    sender: InputSender,
    utf8_text: bool,
}

static DIRECT: Mutex<Option<Direct>> = Mutex::new(None);

fn direct() -> MutexGuard<'static, Option<Direct>> {
    DIRECT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The stream that input goes to from now on, and whether its host takes UTF-8 text.
pub(super) fn attach(sender: InputSender, utf8_text: bool) {
    *direct() = Some(Direct { sender, utf8_text });
}

pub(super) fn detach() {
    *direct() = None;
}

fn deliver(create: impl FnOnce(bool) -> Result<Input>) -> Result<()> {
    let guard = direct();
    let target = guard.as_ref().context("Нет активного потока")?;
    target.sender.send(create(target.utf8_text)?)
}

fn checked<T: TryFrom<jint>>(value: jint, field: &str) -> Result<T> {
    T::try_from(value)
        .ok()
        .with_context(|| format!("Android input field out of range: {field}"))
}

fn button_mask(bits: jint) -> u32 {
    u32::from_ne_bytes(bits.to_ne_bytes())
}

fn send(mut env: EnvUnowned<'_>, create: impl FnOnce() -> Result<Input>) {
    boundary(&mut env, (), |_| deliver(|_| create()));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_inputKey(
    env: EnvUnowned<'_>,
    _: JObject<'_>,
    code: jint,
    down: jboolean,
) {
    send(env, || {
        Ok(Input::Key {
            code: checked(code, "key code")?,
            down,
        })
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_inputMouse(
    env: EnvUnowned<'_>,
    _: JObject<'_>,
    dx: jint,
    dy: jint,
) {
    send(env, || {
        Ok(Input::MouseMove {
            i: checked(dx, "dx")?,
            j: checked(dy, "dy")?,
        })
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_inputAbsoluteMouse(
    env: EnvUnowned<'_>,
    _: JObject<'_>,
    x: jint,
    y: jint,
    width: jint,
    height: jint,
) {
    send(env, || {
        Ok(Input::MouseAbsolute {
            x: checked(x, "x")?,
            y: checked(y, "y")?,
            width: checked(width, "width")?,
            height: checked(height, "height")?,
        })
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_inputButton(
    env: EnvUnowned<'_>,
    _: JObject<'_>,
    button: jint,
    down: jboolean,
) {
    send(env, || {
        Ok(Input::MouseButton {
            button: checked(button, "mouse button")?,
            down,
        })
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_inputScroll(
    env: EnvUnowned<'_>,
    _: JObject<'_>,
    amount: jint,
    horizontal: jboolean,
) {
    send(env, || {
        let amount = checked(amount, "scroll amount")?;
        Ok(if horizontal {
            Input::ScrollHorizontal(amount)
        } else {
            Input::Scroll(amount)
        })
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_inputText(
    mut env: EnvUnowned<'_>,
    _: JObject<'_>,
    value: JString<'_>,
) {
    boundary(&mut env, (), |env| {
        let value = value.try_to_string(env)?;
        deliver(|utf8_text| {
            Ok(if utf8_text {
                Input::Utf8Text(value)
            } else {
                Input::Text(value)
            })
        })
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_inputPen(
    env: EnvUnowned<'_>,
    _: JObject<'_>,
    action: jint,
    tool: jint,
    buttons: jint,
    x: jfloat,
    y: jfloat,
    pressure: jfloat,
    major: jfloat,
    minor: jfloat,
    rotation: jint,
    tilt: jint,
) {
    send(env, || {
        ensure!(
            [x, y, pressure, major, minor]
                .into_iter()
                .all(f32::is_finite),
            "Non-finite pen coordinates"
        );
        Ok(Input::Pen(Pen {
            action: checked(action, "pen action")?,
            tool: checked(tool, "pen tool")?,
            buttons: checked(buttons, "pen buttons")?,
            x,
            y,
            pressure,
            major,
            minor,
            rotation: checked(rotation, "pen rotation")?,
            tilt: checked(tilt, "pen tilt")?,
        }))
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_inputGamepad(
    env: EnvUnowned<'_>,
    _: JObject<'_>,
    slot: jint,
    buttons: jint,
    lt: jint,
    rt: jint,
    lx: jint,
    ly: jint,
    rx: jint,
    ry: jint,
) {
    send(env, || {
        Ok(Input::GamepadSlot {
            slot: checked(slot, "controller slot")?,
            buttons: button_mask(buttons),
            lt: checked(lt, "left trigger")?,
            rt: checked(rt, "right trigger")?,
            lx: checked(lx, "left stick x")?,
            ly: checked(ly, "left stick y")?,
            rx: checked(rx, "right stick x")?,
            ry: checked(ry, "right stick y")?,
        })
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_inputGamepadDisconnect(
    env: EnvUnowned<'_>,
    _: JObject<'_>,
    slot: jint,
) {
    send(env, || {
        Ok(Input::GamepadSlotDisconnect(checked(
            slot,
            "controller slot",
        )?))
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_inputGamepadArrival(
    env: EnvUnowned<'_>,
    _: JObject<'_>,
    slot: jint,
    kind: jint,
    capabilities: jint,
    supported_buttons: jint,
) {
    send(env, || {
        Ok(Input::GamepadArrival {
            slot: checked(slot, "controller slot")?,
            kind: checked(kind, "controller kind")?,
            capabilities: checked(capabilities, "controller capabilities")?,
            supported_buttons: button_mask(supported_buttons),
        })
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_inputGamepadBattery(
    env: EnvUnowned<'_>,
    _: JObject<'_>,
    slot: jint,
    state: jint,
    percent: jint,
) {
    send(env, || {
        Ok(Input::GamepadBattery {
            slot: checked(slot, "controller slot")?,
            state: checked(state, "battery state")?,
            percent: checked(percent, "battery percent")?,
        })
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_inputReset(
    env: EnvUnowned<'_>,
    _: JObject<'_>,
) {
    send(env, || Ok(Input::Reset));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_signed_motion_and_unsigned_pen_sentinels() {
        assert_eq!(checked::<i16>(-32768, "dx").unwrap(), i16::MIN);
        assert_eq!(checked::<i16>(32767, "dx").unwrap(), i16::MAX);
        assert!(checked::<i16>(32768, "dx").is_err());
        assert_eq!(checked::<u8>(255, "tilt").unwrap(), u8::MAX);
        assert_eq!(checked::<u16>(65535, "rotation").unwrap(), u16::MAX);
        assert!(checked::<u8>(-1, "slot").is_err());
        assert!(checked::<u16>(65536, "rotation").is_err());
    }

    #[test]
    fn controller_button_masks_keep_high_bits() {
        assert_eq!(button_mask(i32::MIN | 1), 0x8000_0001);
        assert_eq!(button_mask(-1), u32::MAX);
    }
}
