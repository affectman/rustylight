//! The launcher's pages on a TV: the stream profile and the settings.
use crate::{
    settings::{CODECS, PRESETS, RATES, RESOLUTIONS, TvSettings},
    store::{SETTINGS, Store},
};
use anyhow::Result;
use rustylight_app::{Info, Profile, VideoCodec};
use rustylight_launcher::settings::{self as pages, Field};
use rustylight_launcher::{
    Context, ExtensionPrefs, Front, Prefs, PresetCard, SaveJob, SettingSection, StreamView,
    locale::Language,
    slint::{ModelRc, SharedString, VecModel},
};
use std::{any::Any, sync::Arc};

/// What this TV can decode and show, as the platform found out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TvCaps {
    pub codecs: Vec<VideoCodec>,
    pub hdr: bool,
    /// Audio layouts the TV plays, in channels.
    pub audio: Vec<u8>,
    /// The panel, e.g. 3840 × 2160.
    pub panel: (u32, u32),
    /// The platform's name on the About page, e.g. "LG webOS 23".
    pub platform: String,
}

impl Default for TvCaps {
    fn default() -> Self {
        Self {
            codecs: vec![VideoCodec::H264],
            hdr: false,
            audio: vec![2],
            panel: (1920, 1080),
            platform: String::new(),
        }
    }
}

pub struct TvFront {
    store: Arc<Store>,
    caps: TvCaps,
    saved: (TvSettings, Language),
    draft: (TvSettings, Language),
    /// The draft being saved: what the user changes meanwhile stays in the draft.
    pending: Option<(TvSettings, Language)>,
}

fn text(value: impl Into<SharedString>) -> SharedString {
    value.into()
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

const FIELDS: &[Field<TvFront>] = &[
    Field::toggle(
        "input",
        "remote-cursor",
        "Пульт управляет курсором",
        |f| f.draft.0.remote_cursor,
        |f, value| f.draft.0.remote_cursor = value,
    ),
    Field::toggle(
        "session",
        "stats-overlay",
        "Показывать метрики поверх потока",
        |f| f.draft.0.show_metrics,
        |f, value| f.draft.0.show_metrics = value,
    ),
    Field::toggle(
        "session",
        "auto-end-app",
        "Завершать игру на хосте после сеанса",
        |f| f.draft.0.auto_end_app,
        |f, value| f.draft.0.auto_end_app = value,
    ),
    Field::toggle(
        "session",
        "session-reports",
        "Записывать метрики сеанса в файл",
        |f| f.draft.0.session_reports,
        |f, value| f.draft.0.session_reports = value,
    ),
];

impl TvFront {
    /// Reads the stored settings; unreadable ones start from the defaults.
    pub fn new(store: Arc<Store>, caps: TvCaps) -> Self {
        let settings = read_settings(&store);
        Self {
            store,
            caps,
            saved: (settings.clone(), Language::RUSSIAN),
            draft: (settings, Language::RUSSIAN),
            pending: None,
        }
    }

    /// The saved settings, for a session.
    pub fn saved(&self) -> &TvSettings {
        &self.saved.0
    }

    pub fn caps(&self) -> &TvCaps {
        &self.caps
    }

    fn tr<'a>(&self, source: &'a str) -> &'a str {
        self.draft.1.text(source)
    }

    fn rate_label(&self, fps: u32) -> String {
        format!("{fps} {}", self.tr("Гц"))
    }

    fn resolution_label(&self, key: &str) -> &str {
        RESOLUTIONS
            .iter()
            .find(|(name, ..)| *name == key)
            .map_or("", |(_, label, ..)| self.tr(label))
    }

    fn codec_label(&self, key: &str) -> &str {
        CODECS
            .iter()
            .find(|(name, _)| *name == key)
            .map_or("", |(_, label)| self.tr(label))
    }

    fn decodes(&self, key: &str) -> bool {
        match key {
            "h264" => self.caps.codecs.contains(&VideoCodec::H264),
            "hevc" => self.caps.codecs.contains(&VideoCodec::Hevc),
            "av1" => self.caps.codecs.contains(&VideoCodec::Av1),
            _ => true,
        }
    }

    fn note(&self, label: &str) -> rustylight_launcher::SettingItem {
        rustylight_launcher::SettingItem {
            kind: rustylight_launcher::SettingKind::Note,
            label: text(self.tr(label)),
            enabled: true,
            ..rustylight_launcher::SettingItem::default()
        }
    }
}

/// The stored settings, or the defaults when there are none or they cannot be read.
pub fn read_settings(store: &Store) -> TvSettings {
    match store.read(SETTINGS) {
        Ok(Some(bytes)) => TvSettings::read(&bytes),
        Ok(None) => TvSettings::default(),
        Err(error) => {
            log::error!("Could not read the stream settings: {error:#}");
            TvSettings::default()
        }
    }
}

fn host_codecs(modes: u32) -> String {
    let mut names = vec!["H.264"];
    if modes & (0x100 | 0x200) != 0 {
        names.push("HEVC");
    }
    if modes & (0x10000 | 0x20000) != 0 {
        names.push("AV1");
    }
    names.join(", ")
}

impl Front for TvFront {
    fn is_tv(&self) -> bool {
        true
    }

    fn presets(&self, language: Language) -> Vec<String> {
        PRESETS
            .iter()
            .map(|(name, ..)| language.text(name).to_owned())
            .collect()
    }

    fn subtitle(&self, _: Option<&Info>, language: Language, preset: Option<i32>) -> String {
        let s = self.saved.0.with_preset(preset);
        let resolution = RESOLUTIONS
            .iter()
            .find(|(name, ..)| *name == s.resolution)
            .map_or("", |(_, label, ..)| language.text(label));
        let codec = CODECS
            .iter()
            .find(|(name, _)| *name == s.codec)
            .map_or("", |(_, label)| language.text(label));
        format!("{resolution} · {} {} · {codec}", s.fps, language.text("Гц"))
    }

    fn stream(&self, cx: &Context) -> StreamView {
        let s = &self.draft.0;
        let cards = PRESETS
            .iter()
            .map(|(name, resolution, fps, bitrate, codec)| PresetCard {
                big: text(self.resolution_label(resolution).trim_end_matches('p')),
                small: text(self.rate_label(*fps)),
                name: text(self.tr(name).to_uppercase()),
                detail: text(format!(
                    "{} · {}",
                    self.codec_label(codec),
                    if *bitrate == 0 {
                        self.tr("авто").to_owned()
                    } else {
                        format!("{bitrate} {}", self.tr("Мбит/с"))
                    }
                )),
                enabled: self.decodes(codec),
            })
            .chain([PresetCard {
                big: text("—"),
                small: text(self.tr("вручную")),
                name: text(self.tr("Свой").to_uppercase()),
                detail: text(self.tr("Параметры ниже")),
                enabled: true,
            }])
            .collect();
        let compat: Vec<SharedString> = if cx.hosts.is_empty() {
            vec![text(self.tr(
                "Подключите компьютер — здесь появится, что он поддерживает.",
            ))]
        } else {
            cx.hosts
                .iter()
                .map(|info| text(format!("{} — {}", info.name, host_codecs(info.codec_modes))))
                .collect()
        };
        let bitrate = s.bitrate_mbps.max(1);
        StreamView {
            presets: model(cards),
            preset: s
                .preset()
                .map_or(PRESETS.len() as i32, |index| index as i32),
            summary: text(format!(
                "{} · {}",
                self.resolution_label(&s.resolution),
                self.rate_label(s.fps)
            )),
            compat: model(compat),
            resolutions: model(
                RESOLUTIONS
                    .iter()
                    .map(|(_, label, ..)| text(self.tr(label)))
                    .collect(),
            ),
            resolution: RESOLUTIONS
                .iter()
                .position(|(name, ..)| *name == s.resolution)
                .unwrap_or(1) as i32,
            rates: model(
                RATES
                    .iter()
                    .map(|fps| text(self.rate_label(*fps)))
                    .collect(),
            ),
            rate: RATES.iter().position(|fps| *fps == s.fps).unwrap_or(1) as i32,
            codecs: model(
                CODECS
                    .iter()
                    .map(|(_, label)| text(self.tr(label)))
                    .collect(),
            ),
            codec_available: model(CODECS.iter().map(|(name, _)| self.decodes(name)).collect()),
            codec: CODECS
                .iter()
                .position(|(name, _)| *name == s.codec)
                .unwrap_or(0) as i32,
            auto_bitrate: s.bitrate_mbps == 0,
            bitrate: (bitrate - 1) as f32 / 149.,
            bitrate_text: text(if s.bitrate_mbps == 0 {
                self.tr("Авто").to_owned()
            } else {
                format!("{bitrate} {}", self.tr("Мбит/с"))
            }),
            bitrate_note: text(if s.bitrate_mbps == 0 {
                self.tr("Подбирается по разрешению и частоте")
            } else {
                ""
            }),
            hdr: s.hdr,
            hdr_available: self.caps.hdr,
            chroma: false,
            chroma_available: false,
            full_range: false,
            audio: self
                .caps
                .audio
                .iter()
                .position(|channels| *channels == s.audio_channels)
                .unwrap_or(0) as i32,
            audio_options: model(
                self.caps
                    .audio
                    .iter()
                    .map(|channels| {
                        text(match channels {
                            6 => "5.1",
                            _ => self.tr("Стерео"),
                        })
                    })
                    .collect(),
            ),
        }
    }

    fn sections(&self, _: &Context) -> Vec<SettingSection> {
        let language = self.draft.1;
        let page = |id: &str, title: &str| {
            pages::section(
                id,
                title,
                pages::items(FIELDS, id, self, language),
                language,
            )
        };
        let mut sections = vec![page("input", "Ввод"), page("session", "Во время сеанса")];
        sections.push(
            ExtensionPrefs::from_mask(self.draft.0.rustyshine).section(language, false, false),
        );
        let mut version = self.note("");
        version.label = text(if self.caps.platform.is_empty() {
            format!("Rustylight {}", env!("CARGO_PKG_VERSION"))
        } else {
            format!(
                "Rustylight {} · {}",
                env!("CARGO_PKG_VERSION"),
                self.caps.platform
            )
        });
        sections.push(SettingSection {
            about: true,
            ..pages::section(
                "about",
                "О программе",
                vec![
                    version,
                    self.note("Шрифты Fira Sans — SIL Open Font License 1.1."),
                ],
                language,
            )
        });
        sections
    }

    fn pick_preset(&mut self, index: i32) {
        if let Some((_, resolution, fps, bitrate, codec)) = usize::try_from(index)
            .ok()
            .and_then(|index| PRESETS.get(index))
        {
            if !self.decodes(codec) {
                return;
            }
            let s = &mut self.draft.0;
            s.resolution = (*resolution).to_owned();
            s.fps = *fps;
            s.bitrate_mbps = *bitrate;
            s.codec = (*codec).to_owned();
        }
    }

    fn set_choice(&mut self, key: &str, index: i32) {
        let index = index.max(0) as usize;
        match key {
            "resolution" => {
                if let Some((name, ..)) = RESOLUTIONS.get(index) {
                    self.draft.0.resolution = (*name).to_owned();
                }
            }
            "rate" => {
                if let Some(fps) = RATES.get(index) {
                    self.draft.0.fps = *fps;
                }
            }
            "codec" => {
                if let Some((name, _)) = CODECS.get(index)
                    && self.decodes(name)
                {
                    self.draft.0.codec = (*name).to_owned();
                }
            }
            "audio" => {
                if let Some(channels) = self.caps.audio.get(index) {
                    self.draft.0.audio_channels = *channels;
                }
            }
            key => {
                if !pages::set_choice(FIELDS, self, key, index) {
                    log::warn!("Setting without an entry: {key}");
                }
            }
        }
    }

    fn set_flag(&mut self, key: &str, value: bool) {
        let mut extensions = ExtensionPrefs::from_mask(self.draft.0.rustyshine);
        if extensions.set_flag(key, value) {
            self.draft.0.rustyshine = extensions.mask();
            return;
        }
        match key {
            "auto-bitrate" => self.draft.0.bitrate_mbps = if value { 0 } else { 20 },
            "hdr" => self.draft.0.hdr = value && self.caps.hdr,
            key => {
                if !pages::set_flag(FIELDS, self, key, value) {
                    log::warn!("Setting without an entry: {key}");
                }
            }
        }
    }

    fn set_level(&mut self, key: &str, value: f32) {
        match key {
            // The slider is not active under automatic bitrate.
            "bitrate" if self.draft.0.bitrate_mbps != 0 => {
                self.draft.0.bitrate_mbps = 1 + (value.clamp(0., 1.) * 149.).round() as u32;
            }
            "bitrate" => {}
            key => {
                if !pages::set_level(FIELDS, self, key, value) {
                    log::warn!("Setting without an entry: {key}");
                }
            }
        }
    }

    fn action(&mut self, _: &str, _: &Context) -> Result<()> {
        Ok(())
    }

    fn language(&self) -> Language {
        self.draft.1
    }

    fn dirty(&self) -> bool {
        self.draft != self.saved
    }

    fn save(&mut self) -> Result<SaveJob> {
        let (settings, language) = self.draft.clone();
        let json = serde_json::to_vec_pretty(&settings.clone().sanitized())?;
        let store = self.store.clone();
        self.pending = Some(self.draft.clone());
        Ok(Box::new(move |client, prefs| {
            prefs.language = language;
            client.set_record_metrics(settings.session_reports);
            store.write(SETTINGS, &json)
        }))
    }

    fn load(&mut self, _: Profile, _: bool, prefs: &Prefs) {
        let saving = self.pending.take();
        self.saved = (read_settings(&self.store), prefs.language);
        // Changed after the save started: the newer edits stay, to be saved next. Settings are
        // saved as they change, so a save often returns into a draft that has moved on.
        if saving.is_none_or(|draft| draft == self.draft) {
            self.draft = self.saved.clone();
        }
    }

    fn display(&mut self, size: (u32, u32), _: Option<u32>) {
        self.caps.panel = size;
    }

    fn any(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn front(caps: TvCaps) -> (tempfile::TempDir, TvFront) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        (dir, TvFront::new(store, caps))
    }

    #[test]
    fn a_codec_the_tv_cannot_decode_cannot_be_picked() {
        let (_dir, mut front) = front(TvCaps::default());
        front.set_choice("codec", 2);
        assert_eq!(front.draft.0.codec, "auto");
        front.pick_preset(1);
        assert_eq!(
            front.draft.0.resolution, "1080p",
            "the HEVC preset is refused"
        );
        front.set_flag("hdr", true);
        assert!(!front.draft.0.hdr, "no HDR on a TV without it");
    }

    #[test]
    fn saved_settings_come_back_on_the_next_start() {
        let caps = TvCaps {
            codecs: vec![VideoCodec::H264, VideoCodec::Hevc],
            hdr: true,
            ..TvCaps::default()
        };
        let (dir, mut front) = front(caps.clone());
        front.pick_preset(1);
        front.set_flag("hdr", true);
        front.set_flag("remote-cursor", false);
        assert!(front.dirty());
        let job = front.save().unwrap();
        let mut client = rustylight_app::Client::new(None).unwrap();
        let mut prefs = Prefs::default();
        job(&mut client, &mut prefs).unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let again = TvFront::new(store, caps);
        assert_eq!(again.saved().resolution, "2160p");
        assert!(again.saved().hdr);
        assert!(!again.saved().remote_cursor);
    }

    /// Settings are saved as they change: a save returns while the user is already on the next
    /// control, and must not take that change back.
    #[test]
    fn edits_made_while_saving_are_kept() {
        let (_dir, mut front) = front(TvCaps::default());
        let mut client = rustylight_app::Client::new(None).unwrap();
        let mut prefs = Prefs::default();
        front.set_flag("remote-cursor", false);
        let job = front.save().unwrap();
        // The user changes something else before the save finishes.
        front.set_flag("stats-overlay", true);
        let edited = front.draft.clone();
        job(&mut client, &mut prefs).unwrap();
        front.load(Profile::default(), false, &prefs);
        assert!(!front.saved().remote_cursor);
        assert!(
            !front.saved().show_metrics,
            "only the first change is stored"
        );
        assert!(front.draft == edited, "the newer edit stays in the draft");
        assert!(front.dirty());
        // Nothing changed meanwhile: the draft follows what was saved.
        let job = front.save().unwrap();
        job(&mut client, &mut prefs).unwrap();
        front.load(Profile::default(), false, &prefs);
        assert!(front.saved().show_metrics);
        assert!(!front.dirty());
    }
}
