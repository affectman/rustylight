//! Stream profiles the user picks from: the built-in presets, the lists of sizes and rates,
//! the bitrate scale, and the profile a launch really uses.
use super::DesktopFront;
use crate::config::settings::{CodecPreference, Playback, recommended_bitrate};
use rustylight_app::{Info, Profile};

pub(super) const RESOLUTIONS: [(u32, u32); 5] = [
    (1280, 720),
    (1920, 1080),
    (2560, 1440),
    (2560, 1600),
    (3840, 2160),
];
pub(super) const RATES: [u32; 4] = [30, 60, 90, 120];
/// The longer lists of the display settings: ultrawide and Mac panels, 5K, high refresh rates.
pub(super) const CUSTOM_RESOLUTIONS: [(u32, u32); 21] = [
    (1280, 720),
    (1280, 800),
    (1366, 768),
    (1440, 900),
    (1600, 900),
    (1680, 1050),
    (1920, 1080),
    (1920, 1200),
    (2560, 1080),
    (2560, 1440),
    (2560, 1600),
    (2880, 1800),
    (3024, 1964),
    (3440, 1440),
    (3456, 2234),
    (3840, 1600),
    (3840, 2160),
    (5120, 1440),
    (5120, 2160),
    (5120, 2880),
    (7680, 4320),
];
pub(super) const CUSTOM_RATES: [u32; 13] =
    [24, 30, 48, 50, 60, 72, 75, 90, 100, 120, 144, 165, 240];
pub(super) const CODECS: [CodecPreference; 5] = [
    CodecPreference::Profile,
    CodecPreference::Automatic,
    CodecPreference::H264,
    CodecPreference::Hevc,
    CodecPreference::Av1,
];
const MIN_KBPS: f64 = 500.;
const MAX_KBPS: f64 = 500_000.;

/// Built-in presets: work desktop, high refresh game, constrained network.
pub fn presets() -> [Profile; 3] {
    [
        Profile::default(),
        Profile::gaming(),
        Profile {
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_kbps: 8000,
            hevc: false,
        },
    ]
}

/// The profile of a first start, from the screen and the decoder of this computer, so that
/// the first stream is sharp without a visit to the settings: the size of the screen, at its
/// refresh rate up to 120 Hz. A screen larger than 2560 × 1600 gets 60 Hz, the sharp picture
/// first; "Game 120" is one click away. Without a hardware HEVC decoder the profile stays
/// what H.264 carries well. The bitrate follows the profile (automatic bitrate).
pub fn first_start_profile(size: (u32, u32), rate: Option<u32>, hardware_hevc: bool) -> Profile {
    if !hardware_hevc || size.0 < 1280 || size.1 < 720 {
        return Profile::default();
    }
    // What a stream may be: up to 4K, even sides.
    let scale = (3840. / f64::from(size.0))
        .min(2160. / f64::from(size.1))
        .min(1.);
    let side = |value: u32| ((f64::from(value) * scale) as u32) & !1;
    let (width, height) = (side(size.0), side(size.1));
    let fits_fast = width <= 2560 && height <= 1600;
    let fps = match rate {
        Some(rate) if fits_fast => rate.clamp(60, 120),
        _ => 60,
    };
    let mut profile = Profile {
        width,
        height,
        fps,
        bitrate_kbps: 0,
        hevc: true,
    };
    profile.bitrate_kbps = recommended_bitrate(profile);
    profile
}

/// Bitrate slider position on a logarithmic scale between 0.5 and 500 Mbit/s.
pub fn bitrate_position(kbps: u32) -> f32 {
    ((f64::from(kbps).clamp(MIN_KBPS, MAX_KBPS) / MIN_KBPS).ln() / (MAX_KBPS / MIN_KBPS).ln())
        as f32
}

pub fn bitrate_from_position(position: f32) -> u32 {
    let kbps = MIN_KBPS * (MAX_KBPS / MIN_KBPS).powf(f64::from(position.clamp(0., 1.)));
    ((kbps / 500.).round() * 500.).clamp(MIN_KBPS, MAX_KBPS) as u32
}

/// The general profile, or the preset an app was given in its tile menu.
pub fn app_profile(profile: Profile, preset: Option<i32>) -> Profile {
    app_preset(preset).unwrap_or(profile)
}

fn app_preset(preset: Option<i32>) -> Option<Profile> {
    preset.and_then(|index| presets().get(usize::try_from(index).ok()?).copied())
}

/// What an app starts with: its preset keeps the preset's bitrate (an economical preset must stay
/// economical), while automatic bitrate applies to the general profile.
pub fn app_launch_profile(
    profile: Profile,
    preset: Option<i32>,
    mut playback: Playback,
    hardware_hevc: bool,
    info: Option<&Info>,
) -> Profile {
    if app_preset(preset).is_some() {
        playback.auto_bitrate = false;
    }
    launch_profile(app_profile(profile, preset), playback, hardware_hevc, info)
}

/// Effective profile of a launch: saved profile, automatic bitrate, local and host HEVC support.
pub fn launch_profile(
    profile: Profile,
    playback: Playback,
    hardware_hevc: bool,
    info: Option<&Info>,
) -> Profile {
    Profile {
        hevc: profile.hevc && hardware_hevc && info.is_none_or(|info| info.hevc),
        bitrate_kbps: if playback.auto_bitrate {
            recommended_bitrate(profile)
        } else {
            profile.bitrate_kbps
        },
        ..profile
    }
}

impl DesktopFront {
    pub(super) fn preset_index(&self) -> i32 {
        let profile = self.draft.profile;
        presets()
            .iter()
            .position(|preset| {
                (preset.width, preset.height, preset.fps, preset.hevc)
                    == (profile.width, profile.height, profile.fps, profile.hevc)
                    && (self.draft.playback.auto_bitrate
                        || preset.bitrate_kbps == profile.bitrate_kbps)
            })
            .map_or(3, |index| index as i32)
    }

    pub(super) fn resolution_options(&self) -> Vec<((u32, u32), String)> {
        let mut options = Vec::new();
        if let Some((width, height)) = self.native_size {
            options.push((
                (width, height),
                format!("{} · {width} × {height}", self.tr("Как у экрана")),
            ));
        }
        for (width, height) in RESOLUTIONS {
            if !options.iter().any(|(size, _)| *size == (width, height)) {
                options.push(((width, height), format!("{width} × {height}")));
            }
        }
        let current = (self.draft.profile.width, self.draft.profile.height);
        if !options.iter().any(|(size, _)| *size == current) {
            options.push((
                current,
                format!("{} {} × {}", self.tr("Свой"), current.0, current.1),
            ));
        }
        options
    }

    pub(super) fn rate_options(&self) -> Vec<(u32, String)> {
        let mut options: Vec<_> = RATES
            .iter()
            .map(|fps| (*fps, format!("{fps} {}", self.tr("Гц"))))
            .collect();
        if let Some(rate) = self.native_rate
            && !RATES.contains(&rate)
        {
            options.push((rate, format!("{} · {rate}", self.tr("Как у экрана"))));
        }
        let current = self.draft.profile.fps;
        if !options.iter().any(|(fps, _)| *fps == current) {
            options.push((current, format!("{current} {}", self.tr("Гц"))));
        }
        options
    }

    /// The display settings' list of sizes, with the current one first when it is not in it.
    pub(super) fn custom_resolutions(&self) -> Vec<(u32, u32)> {
        let current = (self.draft.profile.width, self.draft.profile.height);
        let mut sizes = CUSTOM_RESOLUTIONS.to_vec();
        if !sizes.contains(&current) {
            sizes.insert(0, current);
        }
        sizes
    }

    pub(super) fn custom_rates(&self) -> Vec<u32> {
        let mut rates = CUSTOM_RATES.to_vec();
        if !rates.contains(&self.draft.profile.fps) {
            rates.insert(0, self.draft.profile.fps);
        }
        rates
    }

    pub(super) fn effective_bitrate(&self) -> u32 {
        if self.draft.playback.auto_bitrate {
            recommended_bitrate(self.draft.profile)
        } else {
            self.draft.profile.bitrate_kbps
        }
    }
}
