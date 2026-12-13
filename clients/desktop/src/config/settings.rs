use crate::{config::store, media::video::Caps};
use anyhow::{Result, ensure};
use rustylight_app::{StreamOptions, VideoCodec};
use rustylight_launcher::{Notice, Prefs, lenient};
use serde::{Deserialize, Serialize};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Display {
    #[default]
    Windowed,
    /// Fills the screen without a title bar, on the desktop the window was on.
    Borderless,
    /// Switches the display to the stream's size.
    Fullscreen,
    /// A Mac only: the system's full screen, a Space of its own, as the window's green button
    /// makes it. Settings carried to another system are read as [`Self::Borderless`].
    Space,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Pointer {
    #[default]
    Game,
    Desktop,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyboardGrab {
    #[default]
    Off,
    Fullscreen,
    Always,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DecoderMode {
    #[default]
    Automatic,
    Hardware,
    Software,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CodecPreference {
    #[default]
    Profile,
    Automatic,
    H264,
    Hevc,
    Av1,
}

pub use rustylight_player_kit::Scaling;

/// What this device's decoder can open for a stream of one size, with the decoder setting.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Local {
    caps: Caps,
    mode: DecoderMode,
    size: (u32, u32),
}

impl Local {
    pub(crate) fn new(caps: Caps, mode: DecoderMode, size: (u32, u32)) -> Self {
        Self {
            caps: caps.for_decoder(mode),
            mode,
            size,
        }
    }

    /// Decodes the mode on the GPU and, for HDR10, a display can show it. The automatic choice
    /// relies on this, so it never lands on a codec only the CPU could decode.
    fn hardware(self, codec: VideoCodec, options: StreamOptions) -> bool {
        (!options.hdr || self.caps.hdr_display())
            && self
                .caps
                .decodes(codec, options.hdr, options.chroma_444, self.size)
    }

    /// Opens at all: on the GPU, or (unless the hardware decoder is required) in software, which
    /// has every installed codec in 4:2:0.
    fn opens(self, codec: VideoCodec, options: StreamOptions) -> bool {
        if self.hardware(codec, options) {
            return true;
        }
        let software = self.mode != DecoderMode::Hardware
            && !options.chroma_444
            && (!options.hdr || (codec != VideoCodec::H264 && self.caps.hdr_display()))
            && self.caps.installed(codec);
        // H.264 SDR is the last resort everywhere: nothing better can be offered.
        software || (codec == VideoCodec::H264 && !options.hdr && !options.chroma_444)
    }
}

/// The mode a stream uses with one host after giving up what the host cannot encode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub codec: VideoCodec,
    /// The requested options with `codec` set and HDR10 or 4:4:4 cleared if they were given up.
    pub options: StreamOptions,
    /// What was given up, as a [`rustylight_launcher::locale`] key.
    pub notice: Option<&'static str>,
}

impl CodecPreference {
    /// What the stream will use with this host and this device. Like Moonlight, HDR10 and 4:4:4
    /// the host cannot encode, the decoder cannot decode or the display cannot show are given up
    /// (4:4:4 first), and a codec that does not work falls back to the automatic choice, instead
    /// of refusing the stream; the notice says what changed.
    pub(crate) fn for_host(
        self,
        hevc: bool,
        host_modes: u32,
        local: Local,
        options: StreamOptions,
    ) -> Resolved {
        let works = |codec, options| {
            rustylight_app::supports_video(host_modes, codec, options)
                && local.opens(codec, options)
        };
        let preferred = self.resolve(hevc, host_modes, local, options);
        let candidates = [
            (options.hdr, options.chroma_444),
            (options.hdr, false),
            (false, options.chroma_444),
            (false, false),
        ];
        for (hdr, chroma_444) in candidates {
            let candidate = StreamOptions {
                hdr,
                chroma_444,
                ..options
            };
            // A chosen codec stays while it works; the automatic choice is made again for what
            // is left of the mode.
            let codec = if self != Self::Automatic && works(preferred, candidate) {
                preferred
            } else {
                self.resolve(hevc, host_modes, local, candidate)
            };
            if works(codec, candidate) {
                return Resolved {
                    codec,
                    options: StreamOptions {
                        codec: Some(codec),
                        ..candidate
                    },
                    notice: given_up(options, candidate),
                };
            }
        }
        let candidate = StreamOptions {
            hdr: false,
            chroma_444: false,
            ..options
        };
        let codec = Self::Automatic.resolve(hevc, host_modes, local, candidate);
        let wanted = self.resolve(hevc, host_modes, local, candidate);
        Resolved {
            codec,
            options: StreamOptions {
                codec: Some(codec),
                ..candidate
            },
            notice: Some(
                if rustylight_app::supports_video(host_modes, wanted, candidate) {
                    "Это устройство не декодирует выбранный кодек: выбран доступный."
                } else {
                    "Хост не поддерживает выбранный кодек: выбран доступный."
                },
            ),
        }
    }

    pub(crate) fn resolve(
        self,
        hevc: bool,
        host_modes: u32,
        local: Local,
        options: StreamOptions,
    ) -> VideoCodec {
        match self {
            Self::H264 => VideoCodec::H264,
            Self::Hevc => VideoCodec::Hevc,
            Self::Av1 => VideoCodec::Av1,
            Self::Profile if (hevc || options.hdr) && local.opens(VideoCodec::Hevc, options) => {
                VideoCodec::Hevc
            }
            // The best codec the GPU decodes, then the cheapest the decoder opens at all.
            Self::Automatic => rustylight_app::select_video(
                host_modes,
                options,
                [VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264],
                |codec| local.hardware(codec, options),
            )
            .or_else(|| {
                rustylight_app::select_video(
                    host_modes,
                    options,
                    [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1],
                    |codec| local.opens(codec, options),
                )
            })
            .unwrap_or(if options.hdr {
                VideoCodec::Hevc
            } else {
                VideoCodec::H264
            }),
            _ => VideoCodec::H264,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Playback {
    pub display: Display,
    pub pointer: Pointer,
    pub keyboard_grab: KeyboardGrab,
    pub decoder: DecoderMode,
    pub codec: CodecPreference,
    pub hdr: bool,
    pub chroma_444: bool,
    pub full_range: bool,
    pub auto_bitrate: bool,
    pub vsync: bool,
    pub frame_pacing: bool,
    /// A Mac shows every frame on the display's refresh, one after the other, from a short queue:
    /// smoother over an uneven network, at the cost of one to three frames of latency.
    pub smooth_presentation: bool,
    /// After a loss, ask the host to encode from the last frame that arrived (reference frame
    /// invalidation) instead of waiting for a keyframe. Used only when the host offers it.
    pub reference_invalidation: bool,
    pub audio_channels: u8,
    pub local_audio: bool,
    pub mute_unfocused: bool,
    pub gamepad_unfocused: bool,
    pub gamepad_nintendo: bool,
    pub gamepad_mouse: bool,
    pub gamepad_deadzone: u8,
    pub force_player_one: bool,
    pub reverse_scroll: bool,
    pub swap_mouse_buttons: bool,
    pub keep_display_awake: bool,
    pub scaling: Scaling,
    pub auto_quit: bool,
    pub show_metrics: bool,
    pub discord_presence: bool,
    /// Rustyshine extensions this client enables.
    pub rustyshine: rustylight_launcher::ExtensionPrefs,
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            display: Display::Windowed,
            pointer: Pointer::Game,
            keyboard_grab: KeyboardGrab::Off,
            decoder: DecoderMode::Automatic,
            codec: CodecPreference::Profile,
            hdr: false,
            chroma_444: false,
            full_range: false,
            auto_bitrate: false,
            vsync: false,
            frame_pacing: false,
            smooth_presentation: false,
            reference_invalidation: true,
            audio_channels: 2,
            local_audio: false,
            mute_unfocused: false,
            gamepad_unfocused: false,
            gamepad_nintendo: false,
            gamepad_mouse: false,
            gamepad_deadzone: 0,
            force_player_one: false,
            reverse_scroll: false,
            swap_mouse_buttons: false,
            keep_display_awake: true,
            scaling: Scaling::Fit,
            auto_quit: false,
            show_metrics: false,
            discord_presence: false,
            rustyshine: rustylight_launcher::ExtensionPrefs::default(),
        }
    }
}

impl Playback {
    /// What the controllers need to know of these settings.
    pub fn pads(&self) -> rustylight_player_kit::PadOptions {
        rustylight_player_kit::PadOptions {
            force_player_one: self.force_player_one,
            deadzone: self.gamepad_deadzone,
            mouse: self.gamepad_mouse,
            nintendo: self.gamepad_nintendo,
        }
    }

    /// Brings values that were read from disk into the ranges [`Self::validate`] requires, so a
    /// hand-edited or older file never blocks a stream. Returns whether anything changed.
    pub fn sanitize(&mut self) -> bool {
        let before = *self;
        if !matches!(self.audio_channels, 2 | 6 | 8) {
            self.audio_channels = 2;
        }
        self.gamepad_deadzone = self.gamepad_deadzone.min(30);
        if self.hdr && self.full_range {
            self.full_range = false;
        }
        // Only macOS has Spaces: the closest elsewhere is a window that fills the screen.
        if cfg!(not(target_os = "macos")) && self.display == Display::Space {
            self.display = Display::Borderless;
        }
        *self != before
    }

    pub fn validate(self) -> Result<()> {
        ensure!(
            matches!(self.audio_channels, 2 | 6 | 8),
            "Допустимы стерео, 5.1 и 7.1."
        );
        ensure!(
            self.gamepad_deadzone <= 30,
            "Мёртвая зона геймпада должна быть в пределах 0–30%."
        );
        ensure!(
            !self.hdr || !self.full_range,
            "Для HDR10 выберите ограниченный диапазон."
        );
        Ok(())
    }

    pub fn stream_options(self) -> StreamOptions {
        // The window draws the host's pointer as its own cursor in the desktop pointer mode.
        let mut extensions = self.rustyshine.mask() | rustylight_app::extensions::CLIENT_CURSOR;
        if cfg!(any(windows, target_os = "macos")) {
            extensions |= rustylight_app::extensions::CLIPBOARD_BINARY;
        }
        StreamOptions {
            hdr: self.hdr,
            chroma_444: self.chroma_444,
            full_range: self.full_range,
            audio_channels: self.audio_channels,
            local_audio: self.local_audio,
            extensions,
            reference_invalidation: rfi_override(std::env::var_os("RUSTYLIGHT_RFI").as_deref())
                .unwrap_or(self.reference_invalidation),
            ..StreamOptions::default()
        }
    }
}

/// `RUSTYLIGHT_RFI=1` or `0` turns reference invalidation on or off whatever the setting says,
/// for comparing the two on one machine.
fn rfi_override(value: Option<&std::ffi::OsStr>) -> Option<bool> {
    match value?.to_str()? {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

/// The notice for what a stream lost between the request and the mode it uses.
pub(crate) fn given_up(requested: StreamOptions, used: StreamOptions) -> Option<&'static str> {
    match (
        requested.hdr && !used.hdr,
        requested.chroma_444 && !used.chroma_444,
    ) {
        (true, true) => Some("HDR10 и 4:4:4 недоступны: поток SDR 4:2:0."),
        (true, false) => Some("HDR10 недоступен: поток в SDR."),
        (false, true) => Some("4:4:4 недоступен: поток 4:2:0."),
        (false, false) => None,
    }
}

pub fn recommended_bitrate(profile: rustylight_app::Profile) -> u32 {
    let pixels = f64::from(profile.width) * f64::from(profile.height);
    let recommended = 18_000. * (pixels / (1920. * 1080.)).sqrt() * f64::from(profile.fps) / 60.;
    (recommended as u32).clamp(500, 150_000)
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    pub playback: Playback,
    /// Language, hidden apps and auto-launch, shared with the launcher; same JSON keys as before.
    #[serde(flatten)]
    pub prefs: Prefs,
}

/// What the last [`Settings::load`] had to replace, for the launcher's status line.
static LOAD_NOTICE: Mutex<Option<Notice>> = Mutex::new(None);

pub fn take_load_notice() -> Option<Notice> {
    LOAD_NOTICE.lock().ok()?.take()
}

const FILE: &str = "desktop.json";

impl Settings {
    /// Reads `desktop.json`. A value this build cannot read falls back to its default instead
    /// of failing the file: the original is kept as `desktop.json.bad-<unix time>` and
    /// [`take_load_notice`] tells the user. Only an I/O error other than a missing file fails.
    pub fn load() -> Result<Self> {
        let (settings, notice) = Self::load_from(&store::directory()?)?;
        if notice.is_some()
            && let Ok(mut slot) = LOAD_NOTICE.lock()
        {
            *slot = notice;
        }
        Ok(settings)
    }

    /// Whether no settings were ever stored: there is no `desktop.json` yet.
    pub fn is_first_start() -> bool {
        store::directory().is_ok_and(|directory| !directory.join(FILE).exists())
    }

    /// The settings of a first start: the defaults in the language of the system. A file without
    /// a language, written before it was chosen this way, keeps Russian.
    fn first_start() -> Self {
        let mut settings = Self::default();
        settings.prefs.language = rustylight_launcher::locale::Language::system();
        settings
    }

    fn load_from(directory: &Path) -> Result<(Self, Option<Notice>)> {
        let path = directory.join(FILE);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Ok((Self::first_start(), None));
            }
            Err(error) => return Err(error.into()),
        };
        let lenient::Read {
            value: mut settings,
            dropped,
        } = lenient::from_slice::<Self>(&bytes);
        let clamped = settings.playback.sanitize();
        if dropped.is_empty() && !clamped {
            return Ok((settings, None));
        }
        eprintln!(
            "desktop.json: replaced by defaults: {}{}",
            dropped.join(", "),
            if clamped {
                " (out-of-range values clamped)"
            } else {
                ""
            }
        );
        let notice = match keep_copy(&path, &bytes) {
            Ok(copy) => Notice {
                message: "Часть настроек не прочитана и заменена значениями по умолчанию. Копия файла:",
                detail: copy.display().to_string(),
            },
            Err(error) => {
                eprintln!("desktop.json: could not keep a copy: {error:#}");
                Notice {
                    message: "Часть настроек не прочитана и заменена значениями по умолчанию. Копия файла:",
                    detail: String::new(),
                }
            }
        };
        Ok((settings, Some(notice)))
    }

    pub fn save(&self) -> Result<()> {
        self.playback.validate()?;
        Self::save_to(self, &store::directory()?)
    }

    fn save_to(&self, directory: &Path) -> Result<()> {
        std::fs::create_dir_all(directory)?;
        let mut temp = tempfile::NamedTempFile::new_in(directory)?;
        temp.write_all(&serde_json::to_vec(self)?)?;
        temp.as_file().sync_all()?;
        temp.persist(directory.join(FILE))?;
        Ok(())
    }

    /// Moves `desktop.json` aside so the next load starts from defaults.
    pub fn reset() -> Result<Option<PathBuf>> {
        store::move_aside(&store::directory()?.join(FILE))
    }
}

/// Keeps the unreadable original next to it, once per distinct content.
fn keep_copy(path: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let directory = path.parent().unwrap_or(Path::new("."));
    let prefix = format!("{FILE}.bad-");
    for entry in std::fs::read_dir(directory)?.flatten() {
        if entry.file_name().to_string_lossy().starts_with(&prefix)
            && std::fs::read(entry.path()).is_ok_and(|copy| copy == bytes)
        {
            return Ok(entry.path());
        }
    }
    let copy = store::aside_path(path);
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(&copy)?;
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copies(directory: &Path) -> Vec<PathBuf> {
        let mut copies: Vec<_> = std::fs::read_dir(directory)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.to_string_lossy().contains("desktop.json.bad-"))
            .collect();
        copies.sort();
        copies
    }

    #[test]
    fn an_unknown_value_falls_back_alone_and_the_original_is_kept_once() {
        let directory = tempfile::tempdir().unwrap();
        let stored = br#"{"playback":{"display":"hologram","codec":"hevc","vsync":true},"language":"english"}"#;
        std::fs::write(directory.path().join(FILE), stored).unwrap();
        let (settings, notice) = Settings::load_from(directory.path()).unwrap();
        assert_eq!(settings.playback.display, Display::Windowed);
        assert_eq!(settings.playback.codec, CodecPreference::Hevc);
        assert!(settings.playback.vsync);
        assert_eq!(
            settings.prefs.language,
            rustylight_launcher::locale::Language::from_code("en").unwrap()
        );
        let kept = copies(directory.path());
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read(&kept[0]).unwrap(), stored);
        assert_eq!(
            notice.expect("the user is told").detail,
            kept[0].display().to_string()
        );
        // The next start sees the same file and does not pile up copies.
        Settings::load_from(directory.path()).unwrap();
        assert_eq!(copies(directory.path()), kept);
    }

    #[test]
    fn damaged_text_and_out_of_range_values_still_start_the_app() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join(FILE), b"\0\0garbage").unwrap();
        assert_eq!(
            Settings::load_from(directory.path()).unwrap().0.playback,
            Playback::default()
        );
        std::fs::write(
            directory.path().join(FILE),
            br#"{"playback":{"audio_channels":5,"gamepad_deadzone":90,"hdr":true,"full_range":true}}"#,
        )
        .unwrap();
        let playback = Settings::load_from(directory.path()).unwrap().0.playback;
        assert_eq!(playback.audio_channels, 2);
        assert_eq!(playback.gamepad_deadzone, 30);
        assert!(playback.hdr && !playback.full_range);
        playback.validate().unwrap();
        assert_eq!(copies(directory.path()).len(), 2);
    }

    #[test]
    fn a_readable_file_is_used_as_is_and_a_missing_one_gives_defaults() {
        let directory = tempfile::tempdir().unwrap();
        assert_eq!(
            Settings::load_from(directory.path()).unwrap(),
            (Settings::first_start(), None)
        );
        assert_eq!(
            Settings::first_start().prefs.language,
            rustylight_launcher::locale::Language::system()
        );
        let mut settings = Settings::default();
        settings.playback.display = Display::Borderless;
        settings.save_to(directory.path()).unwrap();
        let (loaded, notice) = Settings::load_from(directory.path()).unwrap();
        assert_eq!(loaded.playback.display, Display::Borderless);
        assert!(notice.is_none());
        assert!(copies(directory.path()).is_empty());
    }

    #[test]
    fn the_space_of_a_mac_is_borderless_elsewhere() {
        assert_eq!(serde_json::to_string(&Display::Space).unwrap(), "\"space\"");
        let mut playback = Playback {
            display: Display::Space,
            ..Playback::default()
        };
        let changed = playback.sanitize();
        if cfg!(target_os = "macos") {
            assert!(!changed);
            assert_eq!(playback.display, Display::Space);
        } else {
            assert!(changed);
            assert_eq!(playback.display, Display::Borderless);
        }
    }

    #[test]
    fn defaults_preserve_game_input_window_and_stereo() {
        let current: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(current.playback.display, Display::Windowed);
        assert_eq!(current.playback.pointer, Pointer::Game);
        assert_eq!(current.playback.audio_channels, 2);
        assert!(!current.playback.auto_quit);
        // Frames go to the screen at once unless the owner trades latency for smoothness.
        assert!(!current.playback.smooth_presentation);
    }

    #[test]
    fn reference_invalidation_is_on_for_old_files_and_a_choice_is_kept() {
        let old: Settings = serde_json::from_str(r#"{"playback":{"vsync":true}}"#).unwrap();
        assert!(old.playback.reference_invalidation);
        let off: Settings =
            serde_json::from_str(r#"{"playback":{"reference_invalidation":false}}"#).unwrap();
        assert!(!off.playback.reference_invalidation);
        // The variable wins both ways; anything else leaves the setting in charge.
        assert_eq!(rfi_override(Some("1".as_ref())), Some(true));
        assert_eq!(rfi_override(Some("0".as_ref())), Some(false));
        assert_eq!(rfi_override(Some("yes".as_ref())), None);
        assert_eq!(rfi_override(None), None);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn manual_file_transfers_outside_automatic_clipboard_opt_in() {
        use rustylight_app::extensions::{CLIPBOARD, CLIPBOARD_BINARY};

        let mut playback = Playback::default();
        playback.rustyshine.clipboard = false;
        assert_eq!(
            playback.stream_options().extensions & (CLIPBOARD | CLIPBOARD_BINARY),
            CLIPBOARD_BINARY
        );
        playback.rustyshine.clipboard = true;
        assert_eq!(
            playback.stream_options().extensions & (CLIPBOARD | CLIPBOARD_BINARY),
            CLIPBOARD | CLIPBOARD_BINARY
        );
    }

    #[test]
    fn launcher_language_round_trips_with_old_profiles_defaulting_to_russian() {
        use rustylight_launcher::locale::Language;
        let old: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.prefs.language, Language::RUSSIAN);
        let mut settings = Settings::default();
        settings.prefs.language = Language::from_code("en").unwrap();
        settings.prefs.set_hidden("host", 4, true);
        let restored: Settings =
            serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(restored.prefs.language, Language::from_code("en").unwrap());
        assert!(restored.prefs.is_hidden("host", 4));
    }

    #[test]
    fn per_app_preset_survives_flattened_settings() {
        // The file a Mac wrote after choosing a preset for one game; it failed with
        // "invalid type: string \"613406875\", expected i32".
        let saved: Settings = serde_json::from_str(
            r#"{"playback":{},"language":"russian","profiles":{"host":{"613406875":2}}}"#,
        )
        .unwrap();
        assert_eq!(saved.prefs.app_preset("host", 613406875), Some(2));

        let mut settings = Settings::default();
        settings.prefs.set_app_preset("host", -7, Some(1));
        settings.prefs.set_app_preset("host", 613406875, Some(3));
        let restored: Settings =
            serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(restored.prefs.app_preset("host", -7), Some(1));
        assert_eq!(restored.prefs.app_preset("host", 613406875), Some(3));
    }

    #[test]
    fn unreadable_app_key_is_dropped_instead_of_failing_the_file() {
        let saved: Settings =
            serde_json::from_str(r#"{"profiles":{"host":{"x":2,"5":1},"other":{"y":3}}}"#).unwrap();
        assert_eq!(saved.prefs.app_preset("host", 5), Some(1));
        assert_eq!(saved.prefs, {
            let mut expected = Prefs::default();
            expected.set_app_preset("host", 5, Some(1));
            expected
        });
    }

    fn any(size: (u32, u32)) -> Local {
        Local::new(Caps::unknown(), DecoderMode::Automatic, size)
    }

    #[test]
    fn automatic_codec_respects_the_requested_color_depth_and_chroma() {
        let hdr = StreamOptions {
            hdr: true,
            ..Default::default()
        };
        let full_chroma = StreamOptions {
            chroma_444: true,
            ..Default::default()
        };
        let local = any((1920, 1080));
        assert_eq!(
            CodecPreference::Automatic.resolve(false, 0x10000 | 0x200 | 1, local, hdr),
            VideoCodec::Hevc
        );
        assert_eq!(
            CodecPreference::Automatic.resolve(false, 0x200000 | 0x100 | 1, local, full_chroma),
            VideoCodec::Av1
        );
        let nothing = Local::new(Caps::new(0), DecoderMode::Automatic, (1920, 1080));
        assert_eq!(
            CodecPreference::Automatic.resolve(false, 0x100, nothing, hdr),
            VideoCodec::Hevc
        );
    }

    #[test]
    fn host_preflight_gives_up_what_the_host_cannot_encode_and_says_so() {
        let hdr = StreamOptions {
            hdr: true,
            ..Default::default()
        };
        let full_chroma = StreamOptions {
            chroma_444: true,
            ..Default::default()
        };
        let local = any((1920, 1080));
        // HEVC Main only: HDR10 is given up, HEVC stays.
        let sdr = CodecPreference::Automatic.for_host(false, 0x101, local, hdr);
        assert_eq!(sdr.codec, VideoCodec::Hevc);
        assert!(!sdr.options.hdr);
        assert_eq!(sdr.notice, Some("HDR10 недоступен: поток в SDR."));
        // HEVC Main10: the requested mode as is.
        let kept = CodecPreference::Automatic.for_host(false, 0x201, local, hdr);
        assert_eq!(kept.codec, VideoCodec::Hevc);
        assert!(kept.options.hdr);
        assert_eq!(kept.notice, None);
        assert_eq!(kept.options.codec, Some(VideoCodec::Hevc));
        // H.264 cannot carry HDR10: the user's codec stays, the stream is SDR.
        let h264 = CodecPreference::H264.for_host(false, 0x201, local, hdr);
        assert_eq!((h264.codec, h264.options.hdr), (VideoCodec::H264, false));
        // No 4:4:4 mode on the host: 4:2:0 with a notice.
        let chroma = CodecPreference::Hevc.for_host(false, 0x101, local, full_chroma);
        assert_eq!(chroma.codec, VideoCodec::Hevc);
        assert!(!chroma.options.chroma_444);
        assert_eq!(chroma.notice, Some("4:4:4 недоступен: поток 4:2:0."));
        // A forced codec the host does not offer at all falls back to what it offers.
        let fallback = CodecPreference::Av1.for_host(false, 0x101, local, StreamOptions::default());
        assert_eq!(fallback.codec, VideoCodec::Hevc);
        assert_eq!(
            fallback.notice,
            Some("Хост не поддерживает выбранный кодек: выбран доступный.")
        );
    }

    #[test]
    fn the_device_decides_too_bit_depth_chroma_size_and_display() {
        use crate::media::video::caps::*;
        let hdr = StreamOptions {
            hdr: true,
            ..Default::default()
        };
        let full_chroma = StreamOptions {
            chroma_444: true,
            ..Default::default()
        };
        // A host that encodes every mode of every codec.
        let host = 0x1
            | 0x40000
            | 0x100
            | 0x200
            | 0x80000
            | 0x100000
            | 0x10000
            | 0x20000
            | 0x200000
            | 0x400000;
        let mut gpu = Caps::new(H264 | HEVC | HEVC_10 | SOFT_H264 | SOFT_HEVC | SOFT_AV1);
        gpu.max[0] = (4096, 2304);
        let at = |caps: Caps, size| Local::new(caps, DecoderMode::Automatic, size);
        let hd = (1920, 1080);
        // Without an HDR display the stream is SDR before the host is asked for anything.
        let dark = CodecPreference::Automatic.for_host(false, host, at(gpu, hd), hdr);
        assert_eq!((dark.codec, dark.options.hdr), (VideoCodec::Hevc, false));
        assert_eq!(dark.notice, Some("HDR10 недоступен: поток в SDR."));
        let lit = Caps::new(gpu.flags | HDR_DISPLAY);
        let bright = CodecPreference::Automatic.for_host(false, host, at(lit, hd), hdr);
        assert_eq!((bright.codec, bright.options.hdr), (VideoCodec::Hevc, true));
        // No 4:4:4 decoder: 4:2:0, and the automatic choice skips software-only AV1.
        let chroma = CodecPreference::Automatic.for_host(false, host, at(gpu, hd), full_chroma);
        assert_eq!(
            (chroma.codec, chroma.options.chroma_444),
            (VideoCodec::Hevc, false)
        );
        // Above the GPU's H.264 limit the automatic choice takes HEVC.
        let large = at(gpu, (5120, 2880));
        assert_eq!(
            CodecPreference::Automatic.resolve(false, host, large, StreamOptions::default()),
            VideoCodec::Hevc
        );
        // A codec forced by the user opens in software when the GPU lacks it...
        let forced =
            CodecPreference::Av1.for_host(false, host, at(gpu, hd), StreamOptions::default());
        assert_eq!((forced.codec, forced.notice), (VideoCodec::Av1, None));
        // ...but not when the hardware decoder is required.
        let required = Local::new(gpu, DecoderMode::Hardware, hd);
        let refused =
            CodecPreference::Av1.for_host(false, host, required, StreamOptions::default());
        assert_eq!(refused.codec, VideoCodec::Hevc);
        assert_eq!(
            refused.notice,
            Some("Это устройство не декодирует выбранный кодек: выбран доступный.")
        );
    }
}
