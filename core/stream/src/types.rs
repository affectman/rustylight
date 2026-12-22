//! What a stream is asked for and what it reports: the profile, the options, input and events.
use crate::{
    extensions::{HostCursor, HostDisplay, LatencySample},
    hdr::HdrMode,
};
use serde::{Deserialize, Serialize};

/// Battery states of [`Input::GamepadBattery`], as GameStream numbers them.
pub mod battery {
    pub const UNKNOWN: u8 = 0;
    pub const NOT_PRESENT: u8 = 1;
    pub const DISCHARGING: u8 = 2;
    pub const CHARGING: u8 = 3;
    pub const NOT_CHARGING: u8 = 4;
    pub const FULL: u8 = 5;
    /// The percentage when the device does not report one.
    pub const UNKNOWN_PERCENT: u8 = 0xff;
}

pub struct Config {
    pub url: String,
    pub key: [u8; 16],
    pub key_id: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub hevc: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct StreamOptions {
    pub codec: Option<VideoCodec>,
    pub hdr: bool,
    pub chroma_444: bool,
    pub full_range: bool,
    pub audio_channels: u8,
    pub local_audio: bool,
    pub require_full_encryption: bool,
    /// Rustyshine extensions to enable (`extensions::*`); the caller intersects the
    /// host's offer with the user's settings. Zero for Sunshine and older hosts.
    pub extensions: u32,
    /// The decoder can continue after the host invalidates lost reference frames, so a loss
    /// costs a recovery frame instead of a keyframe. Used only if the host offers it.
    pub reference_invalidation: bool,
}

impl Default for StreamOptions {
    fn default() -> Self {
        Self {
            codec: None,
            hdr: false,
            chroma_444: false,
            full_range: false,
            audio_channels: 2,
            local_audio: false,
            require_full_encryption: false,
            extensions: 0,
            reference_invalidation: false,
        }
    }
}

impl StreamOptions {
    pub fn video_codec(self, legacy_hevc: bool) -> VideoCodec {
        self.codec.unwrap_or(if legacy_hevc {
            VideoCodec::Hevc
        } else {
            VideoCodec::H264
        })
    }

    /// Whether to let the host keep several reference frames. Unlike HEVC and AV1, its H.264
    /// does not say how many pictures may wait in a decoder. The decoders of Windows hold none
    /// back and go on from the recovery frame exactly; the Mac's has not been checked.
    pub(crate) fn takes_many_references(self, legacy_hevc: bool) -> bool {
        self.reference_invalidation
            && (cfg!(windows) || self.video_codec(legacy_hevc) != VideoCodec::H264)
    }
}

impl VideoCodec {
    /// Whether this access unit can restart decoding after a gap in the stream.
    pub fn is_random_access(self, frame: &[u8]) -> bool {
        if self == Self::Av1 {
            // Sequence headers are repeated before keyframes on the negotiated low-overhead stream.
            return frame.first().is_some_and(|header| (header & 0x78) == 0x08)
                || frame.starts_with(&[0x12, 0])
                    && frame.get(2).is_some_and(|header| (header & 0x78) == 0x08);
        }
        frame.windows(4).any(|w| {
            w[..3] == [0, 0, 1]
                && if self == Self::Hevc {
                    (16..=21).contains(&((w[3] >> 1) & 63))
                } else {
                    w[3] & 31 == 5
                }
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AudioLayout {
    pub streams: u8,
    pub coupled_streams: u8,
    pub mapping: Vec<u8>,
}

/// How a DualSense trigger resists the finger: the effect type and its ten parameters, as
/// the pad takes them.
pub type TriggerEffect = [u8; 11];

pub enum Event {
    /// Complete compressed video access unit.
    Video(Vec<u8>),
    /// Single 48 kHz Opus packet.
    Audio(Vec<u8>),
    HdrMode(HdrMode),
    GamepadRumble {
        slot: u8,
        low: u16,
        high: u16,
    },
    GamepadMotionRequest {
        slot: u8,
        sensor: u8,
        rate_hz: u16,
    },
    GamepadTriggerRumble {
        slot: u8,
        left: u16,
        right: u16,
    },
    GamepadLed {
        slot: u8,
        rgb: [u8; 3],
    },
    /// Adaptive triggers of a DualSense. `None` leaves that trigger as it is.
    GamepadTriggerEffects {
        slot: u8,
        left: Option<TriggerEffect>,
        right: Option<TriggerEffect>,
    },
    /// Rustyshine: text copied on the host.
    Clipboard(String),
    /// Rustyshine: the host's active monitors, sent at start and after a switch.
    Displays(Vec<HostDisplay>),
    /// Rustyshine adaptive bitrate: the host's new target in kbit/s.
    HostBitrate(u32),
    /// Rustyshine: the host's pointer, for a client that draws it as its own cursor.
    HostCursor(HostCursor),
    /// Rustyshine: one input-to-frame measurement.
    Latency(LatencySample),
    /// Rustyshine: another device took this session over. Do not reconnect.
    SessionMoved,
    /// The host ended the stream (`0x0109`); resuming would not bring it back.
    HostEnded(HostTermination),
    Error(String),
}

/// A Tailscale address (`100.64.0.0/10` or `fd7a:115c:a1e0::/48`): a WireGuard tunnel with an
/// MTU of 1280, treated as a remote route for both IP versions.
pub fn is_tailscale(ip: std::net::IpAddr) -> bool {
    match ip.to_canonical() {
        std::net::IpAddr::V4(ip) => ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64,
        std::net::IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

/// Media and clipboard text stay out of logs: only their sizes are printed.
impl std::fmt::Debug for Event {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Video(bytes) => write!(f, "Video({} bytes)", bytes.len()),
            Self::Audio(bytes) => write!(f, "Audio({} bytes)", bytes.len()),
            Self::Clipboard(text) => write!(f, "Clipboard({} bytes)", text.len()),
            Self::HdrMode(mode) => f.debug_tuple("HdrMode").field(mode).finish(),
            Self::GamepadRumble { slot, low, high } => f
                .debug_struct("GamepadRumble")
                .field("slot", slot)
                .field("low", low)
                .field("high", high)
                .finish(),
            Self::GamepadMotionRequest {
                slot,
                sensor,
                rate_hz,
            } => f
                .debug_struct("GamepadMotionRequest")
                .field("slot", slot)
                .field("sensor", sensor)
                .field("rate_hz", rate_hz)
                .finish(),
            Self::GamepadTriggerRumble { slot, left, right } => f
                .debug_struct("GamepadTriggerRumble")
                .field("slot", slot)
                .field("left", left)
                .field("right", right)
                .finish(),
            Self::GamepadLed { slot, rgb } => f
                .debug_struct("GamepadLed")
                .field("slot", slot)
                .field("rgb", rgb)
                .finish(),
            Self::GamepadTriggerEffects { slot, left, right } => f
                .debug_struct("GamepadTriggerEffects")
                .field("slot", slot)
                .field("left", left)
                .field("right", right)
                .finish(),
            Self::Displays(displays) => f.debug_tuple("Displays").field(displays).finish(),
            Self::HostBitrate(kbps) => f.debug_tuple("HostBitrate").field(kbps).finish(),
            Self::HostCursor(cursor) => f.debug_tuple("HostCursor").field(cursor).finish(),
            Self::Latency(sample) => f.debug_tuple("Latency").field(sample).finish(),
            Self::SessionMoved => f.write_str("SessionMoved"),
            Self::HostEnded(termination) => f.debug_tuple("HostEnded").field(termination).finish(),
            Self::Error(message) => f.debug_tuple("Error").field(message).finish(),
        }
    }
}

/// Why the host ended the stream, from the code in its `0x0109` termination message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostTermination {
    /// The app closed or the host stopped the session after the stream was running.
    Graceful,
    /// The host stopped before the first video frame arrived.
    BeforeFirstFrame,
    /// The host's capture refused protected content.
    ProtectedContent,
    /// The host could not convert a captured frame for its encoder.
    FrameConversion,
    Other(u32),
}

impl HostTermination {
    /// Sunshine and Rustyshine send `0x80030023` (old hosts the short `0x0100`) for a normal stop;
    /// like moonlight-common-c, it counts as graceful only once frames were seen. The other two
    /// codes come from GeForce Experience.
    pub fn from_code(code: u32, frames_seen: bool) -> Self {
        match code {
            0x8003_0023 | 0x0100 if frames_seen => Self::Graceful,
            0x8003_0023 | 0x0100 => Self::BeforeFirstFrame,
            0x800e_9302 => Self::ProtectedContent,
            0x800e_9403 => Self::FrameConversion,
            other => Self::Other(other),
        }
    }

    /// The code of a termination payload: four or more bytes carry a big-endian `u32`, two bytes
    /// a little-endian `u16`, as moonlight-common-c reads them. An empty payload is a normal stop.
    pub fn code(payload: &[u8]) -> u32 {
        match payload {
            [a, b, c, d, ..] => u32::from_be_bytes([*a, *b, *c, *d]),
            [a, b] => u32::from(u16::from_le_bytes([*a, *b])),
            _ => 0x0100,
        }
    }
}

impl std::fmt::Display for HostTermination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Graceful => f.write_str("the host ended the stream"),
            Self::BeforeFirstFrame => {
                f.write_str("the host ended the stream before the first frame")
            }
            Self::ProtectedContent => f.write_str("the host stopped on protected content"),
            Self::FrameConversion => f.write_str("the host could not convert a captured frame"),
            Self::Other(code) => write!(f, "the host ended the stream (0x{code:08x})"),
        }
    }
}

impl std::error::Error for HostTermination {}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct Pen {
    pub action: u8,
    pub tool: u8,
    pub buttons: u8,
    pub x: f32,
    pub y: f32,
    pub pressure: f32,
    pub major: f32,
    pub minor: f32,
    pub rotation: u16,
    pub tilt: u8,
}

pub enum Input {
    Key {
        code: u16,
        down: bool,
    },
    MouseMove {
        i: i16,
        j: i16,
    },
    MouseAbsolute {
        x: i16,
        y: i16,
        width: i16,
        height: i16,
    },
    /// GameStream numbering: left 1, middle 2, right 3, back 4, forward 5.
    MouseButton {
        button: u8,
        down: bool,
    },
    Scroll(i16),
    ScrollHorizontal(i16),
    Text(String),
    Utf8Text(String),
    Gamepad {
        buttons: u32,
        lt: u8,
        rt: u8,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
    },
    GamepadDisconnect,
    GamepadSlot {
        slot: u8,
        buttons: u32,
        lt: u8,
        rt: u8,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
    },
    GamepadSlotDisconnect(u8),
    GamepadArrival {
        slot: u8,
        kind: u8,
        capabilities: u16,
        supported_buttons: u32,
    },
    GamepadMotion {
        slot: u8,
        sensor: u8,
        axes: [f32; 3],
    },
    GamepadTouch {
        slot: u8,
        action: u8,
        finger: u32,
        x: f32,
        y: f32,
        pressure: f32,
    },
    /// A controller's battery for the host's virtual pad: `state` is one of [`battery`],
    /// `percent` 0–100 or [`battery::UNKNOWN_PERCENT`]. Sunshine passes it on; other hosts
    /// ignore it.
    GamepadBattery {
        slot: u8,
        state: u8,
        percent: u8,
    },
    Touch {
        action: u8,
        pointer: u32,
        x: f32,
        y: f32,
        pressure: f32,
    },
    Pen(Pen),
    ReleaseKeysAndButtons,
    Reset,
    Idr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlClosed;

impl std::fmt::Display for ControlClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("stream control channel closed")
    }
}
impl std::error::Error for ControlClosed {}
