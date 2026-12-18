//! The Android part of the launcher's pages: the stream profile and the settings.
use super::{bridge::*, settings::*};
use anyhow::Result;
use jni::JValue;
use rustylight_app::{Info, Profile};
use rustylight_launcher::settings::{self as pages, Field, Options};
use rustylight_launcher::{
    AppTarget, Context, Front, Prefs, PresetCard, SaveJob, SettingItem, SettingKind,
    SettingSection, StreamView,
    locale::Language,
    slint::{ModelRc, SharedString, VecModel},
};
use std::any::Any;

fn text(value: impl Into<SharedString>) -> SharedString {
    value.into()
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

type Entry = Field<AndroidFront>;

/// Every setting of the settings pages, in the order the pages show them. An entry draws its
/// control and applies its change; the stream profile page has its own layout and rules, and
/// is handled in `stream` and the setters below.
const FIELDS: &[Field<AndroidFront>] = &[
    Entry::picker(
        "display",
        "pacing",
        "Плавность",
        Options::Listed(|f| {
            PACING
                .iter()
                .map(|(_, label)| f.tr(label).to_owned())
                .collect()
        }),
        |f| position(&PACING, &f.draft.0.pacing).max(0) as usize,
        |f, index| {
            if let Some((name, _)) = PACING.get(index) {
                f.draft.0.pacing = (*name).to_owned();
            }
        },
    ),
    Entry::toggle(
        "display",
        "switch-tv-display-mode",
        "Переключать режим телевизора",
        |f| f.draft.0.switch_tv_display_mode,
        |f, value| f.draft.0.switch_tv_display_mode = value,
    )
    .when(|f| f.caps.tv),
    Entry::toggle(
        "display",
        "match-refresh",
        "Подстроить частоту экрана под поток",
        |f| f.draft.0.match_display_refresh,
        |f, value| f.draft.0.match_display_refresh = value,
    )
    .when(|f| !f.caps.tv),
    Entry::toggle(
        "display",
        "stretch",
        "Растянуть изображение",
        |f| f.draft.0.stretch,
        |f, value| f.draft.0.stretch = value,
    ),
    Entry::choice(
        "display",
        "language",
        "Язык интерфейса",
        Options::Listed(|_| Language::all().map(|l| l.name().to_owned()).collect()),
        |f| f.draft.1.index(),
        |f, index| f.draft.1 = Language::from_index(index),
    ),
    Entry::note("audio", "Раскладка звука выбирается в профиле потока."),
    Entry::toggle(
        "audio",
        "audio-effects",
        "Системные эффекты звука",
        |f| f.draft.0.audio_effects,
        |f, value| f.draft.0.audio_effects = value,
    )
    // Some televisions keep the low-latency AAudio output silent; this one is the way out.
    .hint("Если звука нет, включите: звук пойдёт через обычный системный вывод, а не через вывод с низкой задержкой"),
    Entry::toggle(
        "audio",
        "local-audio",
        "Воспроизводить звук также на хосте",
        |f| f.draft.0.local_audio,
        |f, value| f.draft.0.local_audio = value,
    ),
    Entry::toggle(
        "input",
        "remote-cursor",
        "Пульт управляет курсором",
        |f| f.draft.0.remote_cursor,
        |f, value| f.draft.0.remote_cursor = value,
    )
    .hint("Стрелки двигают курсор компьютера, ОК — клик, удержание ОК — правый клик")
    .when(|f| f.caps.tv),
    Entry::toggle(
        "input",
        "direct-pointer",
        "Абсолютный указатель",
        |f| f.draft.0.direct_pointer,
        |f, value| f.draft.0.direct_pointer = value,
    ),
    Entry::toggle(
        "input",
        "swap-face",
        "Поменять местами A/B и X/Y",
        |f| f.draft.0.swap_pad_face_buttons,
        |f, value| f.draft.0.swap_pad_face_buttons = value,
    ),
    Entry::slider(
        "input",
        "deadzone",
        "Мёртвая зона стиков, %",
        |f| f.draft.0.pad_deadzone / 0.25,
        |f| format!("{} %", (f.draft.0.pad_deadzone * 100.).round()),
        |f, value| f.draft.0.pad_deadzone = (value.clamp(0., 1.) * 0.25 * 100.).round() / 100.,
    ),
    Entry::toggle(
        "input",
        "usb-xbox",
        "Прямое управление Xbox по USB",
        |f| f.draft.0.usb_xbox_override,
        |f, value| f.draft.0.usb_xbox_override = value,
    )
    .hint("Android запросит доступ к совместимому контроллеру во время сеанса"),
    Entry::toggle(
        "virtual-gamepad",
        "virtual-pad",
        "Экранный геймпад",
        |f| f.draft.0.virtual_pad,
        |f, value| f.draft.0.virtual_pad = value,
    ),
    Entry::slider(
        "virtual-gamepad",
        "pad-opacity",
        "Непрозрачность геймпада",
        |f| (f.draft.0.pad_opacity - 0.25) / 0.65,
        |f| format!("{} %", (f.draft.0.pad_opacity * 100.).round()),
        |f, value| f.draft.0.pad_opacity = 0.25 + value.clamp(0., 1.) * 0.65,
    )
    .when(|f| f.draft.0.virtual_pad),
    Entry::toggle(
        "virtual-gamepad",
        "pad-haptics",
        "Тактильный отклик",
        |f| f.draft.0.pad_haptics,
        |f, value| f.draft.0.pad_haptics = value,
    )
    .when(|f| f.draft.0.virtual_pad),
    Entry::toggle(
        "session",
        "stats-overlay",
        "Показывать показатели потока",
        |f| f.draft.0.stats_overlay,
        |f, value| f.draft.0.stats_overlay = value,
    ),
    Entry::toggle(
        "session",
        "session-reports",
        "Записывать метрики сеанса в файл",
        |f| f.draft.0.session_reports,
        |f, value| f.draft.0.session_reports = value,
    ),
    Entry::button(
        "session",
        "send-session-reports",
        "Отправить отчёты сеансов",
    ),
    Entry::button("session", "update-app", "Обновить приложение"),
    Entry::toggle(
        "session",
        "connection-warnings",
        "Предупреждения о соединении",
        |f| f.draft.0.connection_warnings,
        |f, value| f.draft.0.connection_warnings = value,
    ),
    Entry::toggle(
        "session",
        "quiet-wifi-direct",
        "Останавливать Wi-Fi Direct на время сеанса",
        |f| f.draft.0.quiet_wifi_direct,
        |f, value| f.draft.0.quiet_wifi_direct = value,
    )
    .when(|f| f.caps.wifi_direct),
    Entry::toggle(
        "session",
        "auto-end",
        "Завершать игру при отключении",
        |f| f.draft.0.auto_end_app,
        |f, value| f.draft.0.auto_end_app = value,
    ),
];

pub(super) struct AndroidFront {
    pub(super) bridge: Bridge,
    pub(super) caps: Capabilities,
    pub(super) saved: (Stream, Language),
    pub(super) draft: (Stream, Language),
    /// The draft being saved: what the user changes meanwhile stays in the draft.
    pending: Option<(Stream, Language)>,
}

impl AndroidFront {
    pub(super) fn new(bridge: Bridge) -> Self {
        let stream = match bridge.string(jni::jni_str!("readSettings")) {
            Ok(json) => read_stream(&json),
            Err(error) => {
                log::error!("Could not read the stream settings: {error:#}");
                Stream::default()
            }
        };
        let caps = bridge.capabilities().unwrap_or_else(|error| {
            log::warn!("Could not read Android device capabilities: {error:#}");
            let tv = bridge.is_tv().unwrap_or_else(|error| {
                log::warn!("Could not identify the Android TV device: {error:#}");
                false
            });
            Capabilities {
                tv,
                ..Capabilities::default()
            }
        });
        Self {
            bridge,
            caps,
            saved: (stream.clone(), Language::RUSSIAN),
            draft: (stream, Language::RUSSIAN),
            pending: None,
        }
    }

    pub(super) fn tr<'a>(&self, source: &'a str) -> &'a str {
        self.draft.1.text(source)
    }

    pub(super) fn preset(&self) -> i32 {
        let s = &self.draft.0;
        PRESETS
            .iter()
            .position(|(_, resolution, fps, bitrate, codec)| {
                s.resolution == *resolution
                    && s.fps == *fps
                    && s.bitrate_mbps == *bitrate
                    && s.codec == *codec
            })
            .map_or(3, |index| index as i32)
    }

    pub(super) fn rate_label(&self, fps: i32) -> String {
        if fps == 0 {
            self.tr("Как у экрана").to_owned()
        } else {
            format!("{fps} {}", self.tr("Гц"))
        }
    }

    pub(super) fn item(&self, kind: SettingKind, key: &str, label: &str) -> SettingItem {
        SettingItem {
            kind,
            key: text(key),
            label: text(self.tr(label)),
            enabled: true,
            ..SettingItem::default()
        }
    }
}

impl Front for AndroidFront {
    fn is_tv(&self) -> bool {
        self.caps.tv
    }

    /// The launcher's timers run under the player activity and under other apps. Without
    /// an answer it keeps working as if it were in front.
    fn in_background(&self) -> bool {
        self.bridge.in_background().unwrap_or(false)
    }

    fn presets(&self, language: Language) -> Vec<String> {
        PRESETS
            .iter()
            .map(|(name, ..)| language.text(name).to_owned())
            .collect()
    }

    fn subtitle(&self, _: Option<&Info>, language: Language, preset: Option<i32>) -> String {
        let s = &with_preset(&self.saved.0, preset);
        let rate = if s.fps == 0 {
            language.text("как у экрана").to_owned()
        } else {
            format!("{} {}", s.fps, language.text("Гц"))
        };
        format!(
            "{} · {rate} · {}",
            language.text(label(&RESOLUTIONS, &s.resolution)),
            language.text(label(&CODECS, &s.codec))
        )
    }

    fn stream(&self, cx: &Context) -> StreamView {
        let s = &self.draft.0;
        let cards = PRESETS
            .iter()
            .map(|(name, resolution, fps, bitrate, codec)| PresetCard {
                big: text(match *resolution {
                    "NATIVE_SAFE" => self.tr("ЭКРАН").to_owned(),
                    other => label(&RESOLUTIONS, other).trim_end_matches('p').to_owned(),
                }),
                small: text(self.rate_label(*fps)),
                name: text(self.tr(name).to_uppercase()),
                detail: text(format!(
                    "{} · {}",
                    self.tr(label(&CODECS, codec)),
                    if *bitrate == 0 {
                        self.tr("авто").to_owned()
                    } else {
                        format!("{bitrate} {}", self.tr("Мбит/с"))
                    }
                )),
                enabled: *codec != "HEVC" || self.caps.hevc120,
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
                .map(|info| {
                    let hdr = if !s.hdr {
                        String::new()
                    } else if info.codec_modes & 0x20200 != 0 {
                        ", HDR10".to_owned()
                    } else {
                        format!(", {}", self.tr("без HDR: не поддерживается"))
                    };
                    text(format!(
                        "{} — {}{hdr}",
                        info.name,
                        rustylight_launcher_codecs(info.codec_modes)
                    ))
                })
                .collect()
        };
        let bitrate = s.bitrate_mbps.max(1);
        StreamView {
            presets: model(cards),
            preset: self.preset(),
            summary: text(format!(
                "{} · {}",
                self.tr(label(&RESOLUTIONS, &s.resolution)),
                self.rate_label(s.fps)
            )),
            compat: model(compat),
            resolutions: model(
                RESOLUTIONS
                    .iter()
                    .map(|(_, label)| text(self.tr(label)))
                    .collect(),
            ),
            resolution: position(&RESOLUTIONS, &s.resolution),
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
            codec_available: model(vec![true, true, self.caps.hevc, self.caps.av1]),
            codec: position(&CODECS, &s.codec),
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
            full_range: s.full_range,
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
                            8 => "7.1",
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
        let mut sections = vec![
            page("display", "Экран"),
            page("audio", "Звук"),
            page("input", "Ввод"),
        ];
        if !self.caps.tv {
            sections.push(page("virtual-gamepad", "Экранный геймпад"));
        }
        sections.push(page("session", "Во время сеанса"));
        sections.push(
            rustylight_launcher::ExtensionPrefs::from_mask(self.draft.0.rustyshine)
                .section(language, true, false),
        );
        let mut version = self.note("");
        version.label = text(format!("Rustylight {}", env!("CARGO_PKG_VERSION")));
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
        if let Some((_, resolution, fps, bitrate, codec)) = PRESETS.get(index as usize) {
            if *codec == "HEVC" && !self.caps.hevc120 {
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
        let caps = self.caps.clone();
        let s = &mut self.draft.0;
        match key {
            "resolution" => {
                if let Some((name, _)) = RESOLUTIONS.get(index) {
                    s.resolution = (*name).to_owned();
                }
            }
            "rate" => {
                if let Some(fps) = RATES.get(index) {
                    s.fps = *fps;
                }
            }
            "codec" => {
                if let Some((name, _)) = CODECS.get(index)
                    && [true, true, caps.hevc, caps.av1][index]
                {
                    s.codec = (*name).to_owned();
                }
            }
            "audio" => {
                if let Some(channels) = caps.audio.get(index) {
                    s.audio_channels = *channels;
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
        let s = &mut self.draft.0;
        let mut extensions = rustylight_launcher::ExtensionPrefs::from_mask(s.rustyshine);
        if extensions.set_flag(key, value) {
            s.rustyshine = extensions.mask();
            return;
        }
        match key {
            "auto-bitrate" => s.bitrate_mbps = if value { 0 } else { 20 },
            "hdr" => {
                s.hdr = value;
                if value {
                    s.full_range = false;
                }
            }
            "full-range" => s.full_range = value && !s.hdr,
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
            "bitrate" => {
                let s = &mut self.draft.0;
                if s.bitrate_mbps != 0 {
                    s.bitrate_mbps = 1 + (value.clamp(0., 1.) * 149.).round() as i32;
                }
            }
            key => {
                if !pages::set_level(FIELDS, self, key, value) {
                    log::warn!("Setting without an entry: {key}");
                }
            }
        }
    }

    fn action(&mut self, key: &str, _: &Context) -> Result<()> {
        match key {
            "send-session-reports" => self.bridge.with(|env, class, activity| {
                env.call_static_method(
                    class,
                    jni::jni_str!("sendSessionReports"),
                    jni::jni_sig!("(Landroid/app/Activity;)V"),
                    &[JValue::Object(activity)],
                )?;
                Ok(())
            })?,
            "update-app" => self.bridge.with(|env, class, activity| {
                env.call_static_method(
                    class,
                    jni::jni_str!("updateApp"),
                    jni::jni_sig!("(Landroid/app/Activity;)V"),
                    &[JValue::Object(activity)],
                )?;
                Ok(())
            })?,
            _ => {}
        }
        Ok(())
    }

    fn language(&self) -> Language {
        self.draft.1
    }

    fn dirty(&self) -> bool {
        self.draft != self.saved
    }

    fn save(&mut self) -> Result<SaveJob> {
        let (stream, language) = self.draft.clone();
        let json = serde_json::to_string(&stream)?;
        let bridge = self.bridge.clone();
        self.pending = Some(self.draft.clone());
        Ok(Box::new(move |_, prefs| {
            prefs.language = language;
            bridge.put_string(jni::jni_str!("writeSettings"), &json)
        }))
    }

    fn load(&mut self, _: Profile, _: bool, prefs: &Prefs) {
        let saving = self.pending.take();
        if let Ok(json) = self.bridge.string(jni::jni_str!("readSettings")) {
            self.saved.0 = read_stream(&json);
        }
        self.saved.1 = prefs.language;
        // Changed after the save started: the newer edits stay, to be saved next. Settings are
        // saved as they change, so a save often returns into a draft that has moved on.
        if saving.is_none_or(|draft| draft == self.draft) {
            self.draft = self.saved.clone();
        }
    }

    fn any(&mut self) -> &mut dyn Any {
        self
    }

    fn app_menu(&self, language: Language) -> Vec<(String, String)> {
        if !self.caps.shortcuts {
            return vec![];
        }
        let label = if self.caps.tv {
            "Добавить в канал Android TV"
        } else {
            "Добавить ярлык на главный экран"
        };
        vec![(language.text(label).to_owned(), "shortcut".to_owned())]
    }

    fn app_action(&mut self, key: &str, target: &AppTarget) -> Result<()> {
        match key {
            "shortcut" => self.bridge.add_shortcut(target),
            _ => Ok(()),
        }
    }
}

impl AndroidFront {
    fn note(&self, label: &str) -> SettingItem {
        self.item(SettingKind::Note, "", label)
    }
}

fn rustylight_launcher_codecs(modes: u32) -> String {
    let mut names = vec!["H.264"];
    if modes & (0x100 | 0x200) != 0 {
        names.push("HEVC");
    }
    if modes & (0x10000 | 0x20000) != 0 {
        names.push("AV1");
    }
    names.join(", ")
}
