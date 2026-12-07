//! The stream settings of a TV and what a session asks the host for.
use rustylight_app::{Profile, StreamOptions, VideoCodec, select_video};
use rustylight_launcher::{ExtensionPrefs, lenient};
use serde::{Deserialize, Serialize};

/// Picture sizes a TV offers, as (key, label, width, height).
pub const RESOLUTIONS: [(&str, &str, u32, u32); 4] = [
    ("720p", "720p", 1280, 720),
    ("1080p", "1080p", 1920, 1080),
    ("1440p", "1440p", 2560, 1440),
    ("2160p", "4K", 3840, 2160),
];
pub const RATES: [u32; 3] = [30, 60, 120];
/// Codec choices as (key, label); "auto" lets the host and the TV agree.
pub const CODECS: [(&str, &str); 4] = [
    ("auto", "Авто"),
    ("h264", "H.264"),
    ("hevc", "HEVC"),
    ("av1", "AV1"),
];
/// (name, resolution key, fps, bitrate in Mbit/s, codec key); a bitrate of 0 is automatic.
pub const PRESETS: [(&str, &str, u32, u32, &str); 3] = [
    ("Работа", "1080p", 60, 0, "auto"),
    ("Игра 4K", "2160p", 60, 0, "hevc"),
    ("Экономно", "720p", 60, 8, "h264"),
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TvSettings {
    pub resolution: String,
    pub fps: u32,
    /// Zero: chosen from the size and the rate.
    pub bitrate_mbps: u32,
    pub codec: String,
    pub hdr: bool,
    /// 2 (stereo) or 6 (5.1).
    pub audio_channels: u8,
    /// In a session the remote's arrows and OK move and click the host's cursor.
    pub remote_cursor: bool,
    pub show_metrics: bool,
    /// Close the app on the host when the session ends.
    pub auto_end_app: bool,
    /// Write a JSONL report of each session.
    pub session_reports: bool,
    /// Rustyshine extensions to request, as `ExtensionPrefs::mask` bits.
    pub rustyshine: u32,
}

impl Default for TvSettings {
    fn default() -> Self {
        Self {
            resolution: "1080p".into(),
            fps: 60,
            bitrate_mbps: 0,
            codec: "auto".into(),
            hdr: false,
            audio_channels: 2,
            remote_cursor: true,
            show_metrics: false,
            auto_end_app: false,
            session_reports: false,
            rustyshine: ExtensionPrefs::default().mask(),
        }
    }
}

impl TvSettings {
    /// Reads stored settings; a field this build cannot read keeps its default.
    pub fn read(bytes: &[u8]) -> Self {
        let read = lenient::from_slice::<Self>(bytes);
        if !read.is_clean() {
            log::warn!(
                "Stream settings fields replaced by defaults: {}",
                read.dropped.join(", ")
            );
        }
        read.value.sanitized()
    }

    /// Values a hand-edited or older file may hold, brought into the offered range.
    pub fn sanitized(mut self) -> Self {
        if !RESOLUTIONS.iter().any(|(key, ..)| *key == self.resolution) {
            self.resolution = Self::default().resolution;
        }
        if !RATES.contains(&self.fps) {
            self.fps = 60;
        }
        if !CODECS.iter().any(|(key, _)| *key == self.codec) {
            self.codec = "auto".into();
        }
        self.bitrate_mbps = self.bitrate_mbps.min(150);
        if self.audio_channels != 6 {
            self.audio_channels = 2;
        }
        self
    }

    /// These settings with an app's own preset applied.
    pub fn with_preset(&self, preset: Option<i32>) -> Self {
        let mut settings = self.clone();
        if let Some((_, resolution, fps, bitrate, codec)) =
            preset.and_then(|index| PRESETS.get(usize::try_from(index).ok()?))
        {
            settings.resolution = (*resolution).to_owned();
            settings.fps = *fps;
            settings.bitrate_mbps = *bitrate;
            settings.codec = (*codec).to_owned();
        }
        settings
    }

    /// The preset these settings are, if any.
    pub fn preset(&self) -> Option<usize> {
        PRESETS
            .iter()
            .position(|(_, resolution, fps, bitrate, codec)| {
                self.resolution == *resolution
                    && self.fps == *fps
                    && self.bitrate_mbps == *bitrate
                    && self.codec == *codec
            })
    }

    pub fn size(&self) -> (u32, u32) {
        RESOLUTIONS
            .iter()
            .find(|(key, ..)| *key == self.resolution)
            .map_or((1920, 1080), |(_, _, width, height)| (*width, *height))
    }

    /// What the stream asks for, before the codec is agreed with the host.
    pub fn profile(&self) -> Profile {
        let (width, height) = self.size();
        let mut profile = Profile {
            width,
            height,
            fps: self.fps,
            bitrate_kbps: 0,
            hevc: false,
        };
        profile.bitrate_kbps = if self.bitrate_mbps == 0 {
            recommended_bitrate(profile)
        } else {
            self.bitrate_mbps * 1000
        };
        profile
    }

    pub fn options(&self) -> StreamOptions {
        StreamOptions {
            hdr: self.hdr,
            audio_channels: self.audio_channels,
            extensions: self.rustyshine,
            ..StreamOptions::default()
        }
    }

    /// Codecs to try, best first: the chosen one alone, or for "auto" every codec the TV
    /// decodes, the more efficient first.
    pub fn candidates(&self, decodable: &[VideoCodec]) -> Vec<VideoCodec> {
        let preferred = match self.codec.as_str() {
            "h264" => Some(VideoCodec::H264),
            "hevc" => Some(VideoCodec::Hevc),
            "av1" => Some(VideoCodec::Av1),
            _ => None,
        };
        match preferred {
            Some(codec) => vec![codec],
            None => [VideoCodec::Hevc, VideoCodec::H264, VideoCodec::Av1]
                .into_iter()
                .filter(|codec| decodable.contains(codec))
                .collect(),
        }
    }
}

/// The stream a session asks for, agreed with what the host can encode and the TV decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Agreed {
    pub profile: Profile,
    pub options: StreamOptions,
    pub codec: VideoCodec,
    /// HDR was asked for but neither side of the pair offers it with the codec.
    pub hdr_dropped: bool,
}

/// Agrees on the codec (and HDR) with the host's modes. `None`: nothing the TV decodes.
pub fn agree(settings: &TvSettings, host_modes: u32, decodable: &[VideoCodec]) -> Option<Agreed> {
    let profile = settings.profile();
    let mut options = settings.options();
    let candidates = settings.candidates(decodable);
    let pick = |options| {
        select_video(host_modes, options, candidates.iter().copied(), |codec| {
            decodable.contains(&codec)
        })
    };
    let mut hdr_dropped = false;
    let codec = match pick(options) {
        Some(codec) => codec,
        None if options.hdr => {
            options.hdr = false;
            hdr_dropped = true;
            pick(options)?
        }
        None => return None,
    };
    options.codec = Some(codec);
    Some(Agreed {
        profile: Profile {
            hevc: codec == VideoCodec::Hevc,
            ..profile
        },
        options,
        codec,
        hdr_dropped,
    })
}

/// The desktop's rule: 18 Mbit/s for 1080p60, scaled by the side of the picture and the rate.
pub fn recommended_bitrate(profile: Profile) -> u32 {
    let pixels = f64::from(profile.width) * f64::from(profile.height);
    let recommended = 18_000. * (pixels / (1920. * 1080.)).sqrt() * f64::from(profile.fps) / 60.;
    (recommended as u32).clamp(500, 150_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    const H264: u32 = 1;
    const HEVC: u32 = 0x100;
    const HEVC_HDR: u32 = 0x200;

    #[test]
    fn unknown_or_out_of_range_values_fall_back() {
        let settings = TvSettings::read(
            br#"{"resolution":"8k","fps":75,"codec":"mpeg2","bitrate_mbps":900,"audio_channels":8,"hdr":true}"#,
        );
        assert_eq!(settings.resolution, "1080p");
        assert_eq!(settings.fps, 60);
        assert_eq!(settings.codec, "auto");
        assert_eq!(settings.bitrate_mbps, 150);
        assert_eq!(settings.audio_channels, 2);
        assert!(settings.hdr, "a valid field survives the broken ones");
    }

    #[test]
    fn auto_prefers_hevc_when_both_sides_have_it() {
        let settings = TvSettings::default();
        let agreed = agree(
            &settings,
            H264 | HEVC,
            &[VideoCodec::H264, VideoCodec::Hevc],
        )
        .unwrap();
        assert_eq!(agreed.codec, VideoCodec::Hevc);
        assert!(agreed.profile.hevc);
        assert_eq!(agreed.options.codec, Some(VideoCodec::Hevc));
        let agreed = agree(&settings, H264, &[VideoCodec::H264, VideoCodec::Hevc]).unwrap();
        assert_eq!(agreed.codec, VideoCodec::H264);
        assert!(!agreed.profile.hevc);
    }

    #[test]
    fn hdr_is_dropped_only_when_no_codec_carries_it() {
        let settings = TvSettings {
            hdr: true,
            ..TvSettings::default()
        };
        let decodable = [VideoCodec::H264, VideoCodec::Hevc];
        let agreed = agree(&settings, H264 | HEVC | HEVC_HDR, &decodable).unwrap();
        assert!(agreed.options.hdr && !agreed.hdr_dropped);
        let agreed = agree(&settings, H264 | HEVC, &decodable).unwrap();
        assert!(!agreed.options.hdr && agreed.hdr_dropped);
    }

    #[test]
    fn a_codec_the_tv_cannot_decode_is_never_chosen() {
        let settings = TvSettings {
            codec: "av1".into(),
            ..TvSettings::default()
        };
        assert_eq!(agree(&settings, 0x10000, &[VideoCodec::H264]), None);
    }

    #[test]
    fn presets_set_the_profile_and_are_recognised() {
        let settings = TvSettings::default().with_preset(Some(1));
        assert_eq!(settings.size(), (3840, 2160));
        assert_eq!(settings.preset(), Some(1));
        assert_eq!(TvSettings::default().preset(), Some(0));
        assert_eq!(settings.profile().bitrate_kbps, 36_000);
        let manual = TvSettings {
            bitrate_mbps: 25,
            ..TvSettings::default()
        };
        assert_eq!(manual.profile().bitrate_kbps, 25_000);
        assert_eq!(manual.preset(), None);
    }
}
