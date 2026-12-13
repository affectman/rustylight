//! The stream settings Android stores, as the Kotlin player reads them, and the lists the
//! pages choose from.
use rustylight_launcher::lenient;
use serde::{Deserialize, Serialize};

/// Mirror of `AndroidSettings` in Kotlin, as written by `AndroidSettings.toJson()`. Read with
/// [`lenient`], so a field one side does not know yet costs that field, not the launcher.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Stream {
    pub(super) resolution: String,
    pub(super) fps: i32,
    pub(super) bitrate_mbps: i32,
    pub(super) codec: String,
    pub(super) hdr: bool,
    pub(super) full_range: bool,
    pub(super) audio_channels: i32,
    pub(super) audio_effects: bool,
    pub(super) local_audio: bool,
    pub(super) stretch: bool,
    pub(super) match_display_refresh: bool,
    #[serde(default = "switch_tv_display_mode_by_default")]
    pub(super) switch_tv_display_mode: bool,
    pub(super) pacing: String,
    pub(super) direct_pointer: bool,
    pub(super) auto_end_app: bool,
    pub(super) stats_overlay: bool,
    #[serde(default)]
    pub(super) session_reports: bool,
    pub(super) connection_warnings: bool,
    /// Stop Wi-Fi Direct listening while a stream runs. A television that waits for a
    /// screen-mirroring peer leaves the stream's channel for a tenth of a second about once a
    /// second to listen, and the stream stands for that long. On unless turned off: the
    /// device then stays visible to screen mirroring during and after a stream.
    pub(super) quiet_wifi_direct: bool,
    pub(super) virtual_pad: bool,
    pub(super) pad_opacity: f32,
    pub(super) pad_haptics: bool,
    pub(super) pad_deadzone: f32,
    pub(super) swap_pad_face_buttons: bool,
    pub(super) usb_xbox_override: bool,
    /// On a TV, the remote's arrows and OK drive the host cursor instead of arrow keys and Enter.
    #[serde(default = "remote_cursor_by_default")]
    pub(super) remote_cursor: bool,
    /// Rustyshine extensions to request, as `ExtensionPrefs::mask` bits.
    #[serde(default = "default_extensions")]
    pub(super) rustyshine: u32,
}

fn default_extensions() -> u32 {
    rustylight_launcher::ExtensionPrefs::default().mask()
}

/// The defaults of `AndroidSettingsStore.read()` in Kotlin.
impl Default for Stream {
    fn default() -> Self {
        Self {
            resolution: "P1080".into(),
            fps: 60,
            bitrate_mbps: 0,
            codec: "AUTO".into(),
            hdr: false,
            full_range: false,
            audio_channels: 2,
            audio_effects: false,
            local_audio: false,
            stretch: false,
            match_display_refresh: true,
            switch_tv_display_mode: true,
            pacing: "LOW_LATENCY".into(),
            direct_pointer: false,
            auto_end_app: false,
            stats_overlay: false,
            session_reports: false,
            connection_warnings: true,
            quiet_wifi_direct: true,
            virtual_pad: false,
            pad_opacity: 0.55,
            pad_haptics: false,
            pad_deadzone: 0.07,
            swap_pad_face_buttons: false,
            usb_xbox_override: false,
            remote_cursor: true,
            rustyshine: default_extensions(),
        }
    }
}

pub(super) fn read_stream(json: &str) -> Stream {
    let read = lenient::from_slice::<Stream>(json.as_bytes());
    if !read.is_clean() {
        log::warn!(
            "Stream settings fields replaced by defaults: {}",
            read.dropped.join(", ")
        );
    }
    read.value
}

fn switch_tv_display_mode_by_default() -> bool {
    true
}

fn remote_cursor_by_default() -> bool {
    true
}

pub(super) const RESOLUTIONS: [(&str, &str); 7] = [
    ("P360", "360p"),
    ("P720", "720p"),
    ("P1080", "1080p"),
    ("P1440", "1440p"),
    ("P2160", "4K"),
    ("NATIVE", "Размер экрана"),
    ("NATIVE_SAFE", "Размер экрана без вырезов"),
];
pub(super) const RATES: [i32; 5] = [30, 60, 90, 120, 0];
pub(super) const CODECS: [(&str, &str); 4] = [
    ("AUTO", "Авто"),
    ("H264", "H.264"),
    ("HEVC", "HEVC"),
    ("AV1", "AV1"),
];
pub(super) const PACING: [(&str, &str); 4] = [
    ("LOW_LATENCY", "Минимальная задержка"),
    ("BALANCED", "Баланс"),
    ("LIMITED", "Баланс с ограничением FPS"),
    ("SMOOTH", "Плавное воспроизведение"),
];
/// (preset name, resolution, fps, bitrate in Mbit/s, codec); 0 means "as the display" / automatic.
pub(super) const PRESETS: [(&str, &str, i32, i32, &str); 3] = [
    ("Экран", "NATIVE_SAFE", 0, 0, "AUTO"),
    ("Игра 120", "P1440", 120, 0, "HEVC"),
    ("Экономно", "P720", 60, 8, "H264"),
];

/// Settings with an app's own preset applied over the general profile.
pub(super) fn with_preset(stream: &Stream, preset: Option<i32>) -> Stream {
    let mut stream = stream.clone();
    if let Some((_, resolution, fps, bitrate, codec)) =
        preset.and_then(|index| PRESETS.get(usize::try_from(index).ok()?))
    {
        stream.resolution = (*resolution).to_owned();
        stream.fps = *fps;
        stream.bitrate_mbps = *bitrate;
        stream.codec = (*codec).to_owned();
    }
    stream
}

pub(super) fn label(options: &[(&str, &'static str)], key: &str) -> &'static str {
    options
        .iter()
        .find(|(name, _)| *name == key)
        .map_or("", |(_, label)| label)
}

pub(super) fn position(options: &[(&str, &str)], key: &str) -> i32 {
    options
        .iter()
        .position(|(name, _)| *name == key)
        .unwrap_or(0) as i32
}
