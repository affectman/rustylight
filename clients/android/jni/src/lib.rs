use std::{cell::RefCell, ptr, time::Duration};

#[cfg(any(target_os = "android", test))]
mod backlog;
mod input;
#[cfg(target_os = "android")]
mod launcher;
#[cfg(target_os = "android")]
mod media;
#[cfg(any(target_os = "android", test))]
mod session_result;
mod wake;

/// Entry of `LauncherActivity` (a NativeActivity): the shared Slint launcher.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: rustylight_launcher::slint::android::AndroidApp) {
    init_android_logging();
    launcher::main(app);
}

#[cfg(target_os = "android")]
fn init_android_logging() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        android_logger::init_once(
            android_logger::Config::default()
                .with_tag("RustylightNative")
                .with_max_level(log::LevelFilter::Info),
        );
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic| {
            log::error!("Rust panic: {panic}");
            previous(panic);
        }));
        log::info!("Android native logging initialized");
    });
}

use anyhow::{Context, Result};
use jni::{
    Env, EnvUnowned, JValue, Outcome, jni_sig, jni_str,
    objects::{JByteArray, JObject, JShortArray, JString},
    strings::JNIString,
    sys::{jboolean, jbyteArray, jlong, jstring},
};
use rustylight_app::{
    Client, Event, HostError, Input, Profile, ReportDelivery, StreamOptions, VideoCodec,
    terminal_resume_error, user_error,
};
use serde::Deserialize;
use serde_json::{Value, json};

// The Android session executor serializes every JNI call on one dedicated thread.
// The client therefore never crosses threads and no raw pointers escape to Java.
thread_local! { static CLIENT: RefCell<Option<Client>> = const { RefCell::new(None) }; }
thread_local! { static MICROPHONE: RefCell<Option<MicrophoneEncoder>> = const { RefCell::new(None) }; }

struct MicrophoneEncoder {
    encoder: opus::Encoder,
    sequence: u16,
    packet: [u8; 998],
}

impl MicrophoneEncoder {
    fn new() -> Result<Self> {
        let mut encoder =
            opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Voip)?;
        encoder.set_bitrate(opus::Bitrate::Bits(32_000))?;
        Ok(Self {
            encoder,
            sequence: 0,
            packet: [0; 998],
        })
    }

    fn encode(&mut self, pcm: &[i16; 480]) -> Result<(u16, Vec<u8>)> {
        let length = self.encoder.encode(pcm, &mut self.packet)?;
        let sequence = self.sequence;
        self.sequence = sequence.wrapping_add(1);
        Ok((sequence, self.packet[..length].to_vec()))
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_sendMicrophone(
    mut env: EnvUnowned<'_>,
    _: JObject<'_>,
    samples: JShortArray<'_>,
) {
    boundary(&mut env, (), |env| {
        let mut pcm = [0; 480];
        anyhow::ensure!(samples.len(env)? == 480, "Invalid microphone frame size");
        samples.get_region(env, 0, &mut pcm)?;
        with_client(|client| {
            let stream = client.stream().context("Нет активного потока")?;
            anyhow::ensure!(
                stream.extensions() & rustylight_app::extensions::MICROPHONE != 0,
                "Хост не согласовал микрофон"
            );
            MICROPHONE.with_borrow_mut(|slot| {
                if slot.is_none() {
                    *slot = Some(MicrophoneEncoder::new()?);
                }
                let (sequence, bytes) = slot
                    .as_mut()
                    .context("Нет кодировщика микрофона")?
                    .encode(&pcm)?;
                stream.send_microphone(sequence, bytes)
            })
        })
    });
}

fn with_client<T>(f: impl FnOnce(&mut Client) -> Result<T>) -> Result<T> {
    CLIENT.with_borrow_mut(|slot| f(slot.as_mut().context("Клиент не инициализирован")?))
}

/// Every JNI entry point runs here. A Rust error becomes a Java exception; so does a panic,
/// which would otherwise abort the whole app at the `extern "system"` boundary. The error
/// is thrown inside the attachment, while an `Env` exists; the entry point then returns
/// `fallback`, which Java ignores because an exception is pending.
fn boundary<'local, T>(
    env: &mut EnvUnowned<'local>,
    fallback: T,
    f: impl FnOnce(&mut Env<'local>) -> Result<T>,
) -> T {
    let outcome = env.with_env_no_catch(|env| -> jni::errors::Result<Option<T>> {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(env)))
            .unwrap_or_else(|panic| {
                let message = panic
                    .downcast_ref::<&str>()
                    .map(|text| (*text).to_owned())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown panic".into());
                #[cfg(target_os = "android")]
                log::error!("Native panic at the JNI boundary: {message}");
                Err(anyhow::anyhow!("Внутренняя ошибка клиента: {message}"))
            });
        match result {
            Ok(value) => Ok(Some(value)),
            Err(error) => {
                if !env.exception_check() {
                    let class = match error.downcast_ref::<HostError>() {
                        Some(HostError::Revoked | HostError::Unpaired) => {
                            jni_str!("dev/rustylight/client/PairingRequired")
                        }
                        Some(HostError::CertificateChanged) => {
                            jni_str!("dev/rustylight/client/TrustChanged")
                        }
                        #[cfg(target_os = "android")]
                        _ if error.downcast_ref::<media::NativeFailure>().is_some() => {
                            jni_str!("dev/rustylight/client/NativeMediaFailure")
                        }
                        _ if terminal_resume_error(&error) => {
                            jni_str!("dev/rustylight/client/HostRejected")
                        }
                        _ => jni_str!("java/lang/IllegalStateException"),
                    };
                    // Returns Err(JavaException) once the exception is pending.
                    let _ = env.throw_new(class, JNIString::from(user_error(&error)));
                }
                Ok(None)
            }
        }
    });
    match outcome.into_outcome() {
        Outcome::Ok(Some(value)) => value,
        Outcome::Ok(None) | Outcome::Err(_) | Outcome::Panic(_) => fallback,
    }
}

/// Throws a Java exception of `class` with `message`, which the entry point then reports.
fn throw(env: &mut Env<'_>, class: &jni::strings::JNIStr, message: impl AsRef<str>) -> Result<()> {
    match env.throw_new(class, JNIString::from(message.as_ref())) {
        Ok(()) | Err(jni::errors::Error::JavaException) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_init(
    mut env: EnvUnowned<'_>,
    _: JObject<'_>,
    state: JByteArray<'_>,
) {
    #[cfg(target_os = "android")]
    init_android_logging();
    boundary(&mut env, (), |env| {
        let bytes = (!state.is_null())
            .then(|| env.convert_byte_array(state))
            .transpose()?;
        let client = Client::new(bytes.as_deref())?;
        CLIENT.with_borrow_mut(|slot| *slot = Some(client));
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_snapshot(
    mut env: EnvUnowned<'_>,
    _: JObject<'_>,
) -> jbyteArray {
    boundary(&mut env, ptr::null_mut(), |env| {
        let bytes = with_client(|c| c.snapshot())?;
        Ok(env.byte_array_from_slice(&bytes)?.into_raw())
    })
}

/// The session's profile laid over one the launcher saved since (`Client::snapshot_over`).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_snapshotOver(
    mut env: EnvUnowned<'_>,
    _: JObject<'_>,
    newer: JByteArray<'_>,
) -> jbyteArray {
    boundary(&mut env, ptr::null_mut(), |env| {
        let newer = env.convert_byte_array(newer)?;
        let bytes = with_client(|c| c.snapshot_over(&newer))?;
        Ok(env.byte_array_from_slice(&bytes)?.into_raw())
    })
}

/// Hands one session report to the saved computer it was recorded on, with a client read
/// from `profile` (the stored client profile). The launcher sends reports while no stream
/// runs, so this client is the caller's own and not the session worker's. Answers "sent", or
/// "unsupported" when the computer does not keep reports; failures throw.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_sendSessionReport(
    mut env: EnvUnowned<'_>,
    _: JObject<'_>,
    profile: JByteArray<'_>,
    host_id: JString<'_>,
    report: JByteArray<'_>,
) -> jstring {
    boundary(&mut env, ptr::null_mut(), |env| {
        let profile = env.convert_byte_array(profile)?;
        let host_id = host_id.try_to_string(env)?;
        let report = env.convert_byte_array(report)?;
        let mut client = Client::new(Some(&profile))?;
        let answer = match client.send_report(&host_id, &report)? {
            ReportDelivery::Sent => "sent",
            ReportDelivery::Unsupported => "unsupported",
        };
        Ok(env.new_string(answer)?.into_raw())
    })
}

#[derive(Deserialize)]
struct RequestedProfile {
    #[serde(flatten)]
    basic: Profile,
    #[serde(flatten)]
    options: StreamOptions,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    Discover,
    Stats,
    Saved,
    Last,
    Inspect {
        address: String,
    },
    /// The id of the saved computer at this address, or null.
    HostId {
        address: String,
    },
    Forget {
        address: String,
    },
    Pair {
        pin: String,
    },
    Apps,
    AppAsset {
        app: i32,
    },
    Wake {
        address: String,
    },
    Rename {
        address: String,
        name: String,
    },
    SelectVideo {
        profile: RequestedProfile,
        decodable: Vec<VideoCodec>,
    },
    Start {
        app: i32,
        resume: bool,
        profile: RequestedProfile,
        replace: Option<i32>,
        /// Continue the game another paired device runs on a Rustyshine host.
        #[serde(default)]
        takeover: bool,
    },
    /// Rustyshine: put text on the host clipboard.
    Clipboard {
        text: String,
    },
    /// Rustyshine: capture another host monitor.
    SelectDisplay {
        id: u32,
    },
    Disconnect,
    Cancel {
        expected: i32,
    },
    /// Rustyshine: end the session and put the computer to sleep.
    Sleep,
    Idr,
}

impl Request {
    fn execute(self, c: &mut Client) -> Result<Value> {
        match self {
            Self::Discover => Ok(json!(c.discover()?)),
            Self::Stats => Ok(json!(c.stream_metrics())),
            Self::Saved => Ok(json!(c.saved())),
            Self::Last => {
                let Some((address, app, profile)) = c.last() else {
                    return Ok(Value::Null);
                };
                let mut profile = serde_json::to_value(profile)?;
                let options = serde_json::to_value(c.last_options())?;
                let profile = profile.as_object_mut().context("Expected profile object")?;
                profile.extend(
                    options
                        .as_object()
                        .context("Expected options object")?
                        .clone(),
                );
                Ok(json!([address, app, profile]))
            }
            Self::Inspect { address } => Ok(json!(c.inspect(&address)?)),
            Self::HostId { address } => Ok(json!(c.host_id(&address))),
            Self::Forget { address } => {
                c.forget(&address)?;
                Ok(Value::Null)
            }
            Self::Pair { pin } => {
                c.pair(&pin)?;
                Ok(Value::Null)
            }
            Self::Apps => Ok(json!(c.apps()?)),
            Self::AppAsset { app } => Ok(json!(c.app_asset(app)?.map(hex::encode))),
            Self::Wake { address } => {
                c.wake_host(&address)?;
                Ok(Value::Null)
            }
            Self::Rename { address, name } => {
                c.rename_host(&address, &name)?;
                Ok(Value::Null)
            }
            Self::SelectVideo { profile, decodable } => {
                Ok(json!({ "codec": c.select_video(profile.options, decodable)? }))
            }
            Self::Start {
                app,
                resume,
                profile,
                replace,
                takeover,
            } => {
                if takeover {
                    c.take_over(app, profile.basic, profile.options)?;
                } else if let Some(expected) = replace {
                    c.switch_app(app, expected, profile.basic, profile.options)?;
                } else {
                    c.start_with_options(app, resume, profile.basic, profile.options)?;
                }
                MICROPHONE.with_borrow_mut(|slot| *slot = None);
                Ok(json!({
                    "opus": c.audio_layout(),
                    "native_pen": c.supports_touch_input(),
                    "extensions": c.stream().map_or(0, rustylight_app::Stream::extensions),
                    "offers_sleep": c.offers_sleep(),
                }))
            }
            Self::Clipboard { text } => {
                c.stream()
                    .context("Нет активного потока")?
                    .set_clipboard(text)?;
                Ok(Value::Null)
            }
            Self::SelectDisplay { id } => {
                c.stream()
                    .context("Нет активного потока")?
                    .select_display(id)?;
                Ok(Value::Null)
            }
            Self::Disconnect => {
                c.disconnect();
                Ok(Value::Null)
            }
            Self::Cancel { expected } => {
                c.cancel_expected(expected)?;
                Ok(Value::Null)
            }
            Self::Sleep => {
                c.sleep_host()?;
                Ok(Value::Null)
            }
            Self::Idr => {
                c.send(Input::Idr)?;
                Ok(Value::Null)
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_command(
    mut env: EnvUnowned<'_>,
    _: JObject<'_>,
    command: JString<'_>,
) -> jstring {
    boundary(&mut env, ptr::null_mut(), |env| {
        let request = command.try_to_string(env)?;
        let command: Request = serde_json::from_str(&request)?;
        let result = with_client(|c| command.execute(c))?;
        Ok(env.new_string(result.to_string())?.into_raw())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_pump(
    mut env: EnvUnowned<'_>,
    _: JObject<'_>,
    output: JObject<'_>,
    media_handle: jlong,
) -> jboolean {
    #[cfg(not(target_os = "android"))]
    let _ = media_handle;
    boundary(&mut env, false, |env| {
        let event = match with_client(|c| c.poll(Duration::ZERO)) {
            Ok(Some(event)) => event,
            Ok(None) => return Ok(false),
            Err(error) => {
                throw(
                    env,
                    jni_str!("dev/rustylight/client/StreamInterrupted"),
                    error.to_string(),
                )?;
                return Ok(false);
            }
        };
        match event {
            Event::Video(mut bytes) => {
                if bytes.is_empty() { return Ok(true); }
                #[cfg(target_os = "android")]
                if media_handle != 0 {
                    // SAFETY: Kotlin holds the media monitor throughout pump().
                    let media = unsafe { media::get(media_handle) };
                    if media::native_result(media.video(env, &output, bytes))? {
                        with_client(|client| client.send(Input::Idr))?;
                    }
                    return Ok(true);
                }
                // SAFETY: The Kotlin fallback copies from the borrowed ByteBuffer synchronously.
                let buffer = unsafe { env.new_direct_byte_buffer(bytes.as_mut_ptr(), bytes.len()) }?;
                env.call_method(&output, jni_str!("video"), jni_sig!("(Ljava/nio/ByteBuffer;)V"), &[JValue::Object(&buffer)])?;
                Ok(true)
            }
            Event::Audio(bytes) => {
                #[cfg(target_os = "android")]
                if media_handle != 0 {
                    // An empty packet marks a loss; libopus conceals it.
                    // SAFETY: Kotlin holds the media monitor throughout pump().
                    let media = unsafe { media::get(media_handle) };
                    media::native_result(media.audio(env, &output, &bytes))?;
                    return Ok(true);
                }
                // MediaCodec's Opus decoder has no concealment for an empty buffer.
                if bytes.is_empty() {
                    return Ok(true);
                }
                let array = env.byte_array_from_slice(&bytes)?;
                env.call_method(&output, jni_str!("audio"), jni_sig!("([B)V"), &[JValue::Object(&array)])?;
                Ok(true)
            }
            Event::HdrMode(mode) => {
                let info = mode.metadata.map(android_hdr_info);
                #[cfg(target_os = "android")]
                if media_handle != 0 {
                    // SAFETY: Kotlin holds the media monitor throughout pump().
                    unsafe { media::get(media_handle) }
                        .hdr(mode.enabled, info)?;
                }
                let array = env.byte_array_from_slice(info.as_ref().map_or(&[], |info| info.as_slice()))?;
                env.call_method(&output, jni_str!("hdrMode"), jni_sig!("(Z[B)V"), &[JValue::Bool(mode.enabled), JValue::Object(&array)])?;
                Ok(true)
            }
            event @ (Event::GamepadRumble { slot, low, high }
            | Event::GamepadTriggerRumble {
                slot,
                left: low,
                right: high,
            }) => {
                let method = if matches!(event, Event::GamepadTriggerRumble { .. }) {
                    jni_str!("rumbleTriggers")
                } else {
                    jni_str!("rumble")
                };
                env.call_method(
                    &output,
                    method,
                    jni_sig!("(III)V"),
                    &[
                        JValue::Int(i32::from(slot)),
                        JValue::Int(i32::from(low)),
                        JValue::Int(i32::from(high)),
                    ],
                )?;
                Ok(true)
            }
            Event::GamepadMotionRequest { .. }
            | Event::GamepadLed { .. }
            | Event::GamepadTriggerEffects { .. }
            // Android does not ask for the host's pointer shape.
            | Event::HostCursor(_)
            // Counted in the stream metrics.
            | Event::HostBitrate(_)
            | Event::Latency(_) => Ok(true),
            Event::Clipboard(text) => {
                let text = env.new_string(text)?;
                env.call_method(
                    &output,
                    jni_str!("clipboard"),
                    jni_sig!("(Ljava/lang/String;)V"),
                    &[JValue::Object(&text)],
                )?;
                Ok(true)
            }
            Event::Displays(list) => {
                let list = env.new_string(serde_json::to_string(&list)?)?;
                env.call_method(
                    &output,
                    jni_str!("displays"),
                    jni_sig!("(Ljava/lang/String;)V"),
                    &[JValue::Object(&list)],
                )?;
                Ok(true)
            }
            Event::SessionMoved => {
                env.call_method(&output, jni_str!("sessionMoved"), jni_sig!("()V"), &[])?;
                Ok(true)
            }
            // A stream broken by a takeover ends like one: resuming would take the game back.
            Event::Error(_) if with_client(|c| Ok(c.stream().is_some_and(|s| s.moved())))? => {
                env.call_method(&output, jni_str!("sessionMoved"), jni_sig!("()V"), &[])?;
                Ok(true)
            }
            Event::Error(message) => {
                throw(env, jni_str!("dev/rustylight/client/StreamInterrupted"), message)?;
                Ok(false)
            }
            // `boundary` turns this into HostRejected: the player ends without resuming.
            Event::HostEnded(termination) => Err(anyhow::Error::new(termination)),
        }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_setStreamWake(
    mut env: EnvUnowned<'_>,
    _: JObject<'_>,
    runnable: JObject<'_>,
) {
    boundary(&mut env, (), |env| {
        let wake = wake::JavaWake::new(env, &runnable)?;
        with_client(|client| {
            let stream = client.stream().context("Нет активного потока")?;
            stream.set_event_waker(move || wake.signal())?;
            input::attach(stream.input_sender(), client.supports_utf8_text());
            Ok(())
        })
    });
}

fn android_hdr_info(metadata: rustylight_app::HdrMetadata) -> [u8; 25] {
    let mut bytes = [0; 25];
    // Android's TYPE1 descriptor starts with a zero ID followed by CTA-861.3 words.
    for (slot, field) in bytes[1..]
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(metadata.static_info_fields())
    {
        *slot = field.to_le_bytes();
    }
    bytes
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_close(_: EnvUnowned<'_>, _: JObject<'_>) {
    input::detach();
    MICROPHONE.with_borrow_mut(|slot| *slot = None);
    CLIENT.with_borrow_mut(|slot| {
        slot.take();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microphone_frames_are_decodable_and_sequence_wraps() {
        let mut encoder = MicrophoneEncoder::new().unwrap();
        encoder.sequence = u16::MAX;
        let mut decoder = opus::Decoder::new(48_000, opus::Channels::Mono).unwrap();
        for expected in [u16::MAX, 0] {
            let pcm = std::array::from_fn(|i| if i % 80 < 40 { 3000 } else { -3000 });
            let (sequence, packet) = encoder.encode(&pcm).unwrap();
            assert_eq!(sequence, expected);
            assert!(packet.len() <= 998);
            let mut decoded = [0; 480];
            assert_eq!(decoder.decode(&packet, &mut decoded, false).unwrap(), 480);
            assert!(decoded.iter().any(|&sample| sample != 0));
        }
    }

    #[test]
    fn android_hdr_static_info_uses_type_one_and_little_endian_words() {
        let metadata = rustylight_app::HdrMetadata {
            chromaticity: [35400, 14600, 8500, 39850, 6550, 2300, 15635, 16450],
            max_display_luminance: 1000,
            min_display_luminance: 5,
            max_content_light_level: 800,
            max_frame_average_light_level: 600,
            max_full_frame_luminance: 400,
        };
        let bytes = android_hdr_info(metadata);
        assert_eq!(bytes[0], 0);
        assert_eq!(bytes[1..3], 35400u16.to_le_bytes());
        assert_eq!(bytes[17..21], [232, 3, 5, 0]);
        assert_eq!(bytes[21..], [32, 3, 88, 2]);
    }
    use rustylight_app::VideoCodec;

    #[test]
    fn start_accepts_legacy_and_extended_profile_payloads() {
        let old = r#"{"op":"start","app":1,"resume":true,"profile":{"width":2560,"height":1600,"fps":120,"bitrate_kbps":62000,"hevc":true}}"#;
        let Request::Start { profile, .. } = serde_json::from_str(old).unwrap() else {
            panic!("Start expected")
        };
        assert!(profile.basic.hevc);
        assert_eq!(profile.options.audio_channels, 2);
        assert_eq!(
            profile.options.video_codec(profile.basic.hevc),
            VideoCodec::Hevc
        );

        let new = r#"{"op":"start","app":1,"resume":false,"profile":{"width":1920,"height":1080,"fps":60,"bitrate_kbps":18000,"hevc":false,"codec":"av1","hdr":true,"audio_channels":8}}"#;
        let Request::Start { profile, .. } = serde_json::from_str(new).unwrap() else {
            panic!("Start expected")
        };
        assert_eq!(profile.options.codec, Some(VideoCodec::Av1));
        assert!(profile.options.hdr);
        assert_eq!(profile.options.audio_channels, 8);
    }
}
