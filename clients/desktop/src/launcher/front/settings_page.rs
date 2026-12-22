//! The settings pages: every setting listed once, and the page about the program.
use super::{DesktopFront, ReleaseStatus, ReportsStatus};
use crate::config::settings::{DecoderMode, Display, KeyboardGrab, Pointer, Scaling};
use anyhow::Result;
use rustylight_launcher::{
    SettingItem, SettingKind, SettingSection,
    locale::Language,
    settings::{self, Field, Options},
    slint::SharedString,
};
use std::process::Command;

type Entry = Field<DesktopFront>;

/// The window modes of the "Окно трансляции" choice, option by option. Only macOS has Spaces.
#[cfg(target_os = "macos")]
const DISPLAYS: &[(&str, Display)] = &[
    ("Окно", Display::Windowed),
    ("Без рамки", Display::Borderless),
    ("Полный экран", Display::Fullscreen),
    ("Полный экран macOS", Display::Space),
];
#[cfg(not(target_os = "macos"))]
const DISPLAYS: &[(&str, Display)] = &[
    ("Окно", Display::Windowed),
    ("Без рамки", Display::Borderless),
    ("Полный экран", Display::Fullscreen),
];

/// What tells the two kinds of full screen on a Mac apart; elsewhere there is one.
const DISPLAY_HINT: &str = if cfg!(target_os = "macos") {
    "«Полный экран macOS» — отдельный Space, как от зелёной кнопки окна: к другим рабочим столам можно листать жестом. «Полный экран» переключает экран в режим потока"
} else {
    ""
};

/// The options of [`DISPLAYS`] as the choice shows them.
const DISPLAY_LABELS: &[&str] = &{
    let mut labels = [""; DISPLAYS.len()];
    let mut index = 0;
    while index < DISPLAYS.len() {
        labels[index] = DISPLAYS[index].0;
        index += 1;
    }
    labels
};

/// Every setting of the settings pages, in the order the pages show them. An entry draws its
/// control and applies its change; the stream profile page has its own layout and its own
/// rules between the options, and is handled in `stream` and the setters below.
pub(super) const FIELDS: &[Field<DesktopFront>] = &[
    Entry::choice(
        "display",
        "display",
        "Окно трансляции",
        Options::Fixed(DISPLAY_LABELS),
        |f| {
            DISPLAYS
                .iter()
                .position(|(_, display)| *display == f.draft.playback.display)
                .unwrap_or(0)
        },
        |f, index| f.draft.playback.display = DISPLAYS[index.min(DISPLAYS.len() - 1)].1,
    )
    .hint(DISPLAY_HINT),
    Entry::choice(
        "display",
        "scaling",
        "Масштаб изображения",
        Options::Fixed(&["Вписать", "Растянуть", "Заполнить"]),
        |f| f.draft.playback.scaling as usize,
        |f, index| {
            f.draft.playback.scaling =
                [Scaling::Fit, Scaling::Stretch, Scaling::Fill][index.min(2)];
        },
    )
    .hint("Если форма окна не совпадает с потоком: чёрные поля, растяжение или обрезка краёв"),
    Entry::choice(
        "display",
        "decoder",
        "Декодер",
        Options::Fixed(&["Авто", "Аппаратный", "Программный"]),
        |f| f.draft.playback.decoder as usize,
        |f, index| {
            f.draft.playback.decoder = [
                DecoderMode::Automatic,
                DecoderMode::Hardware,
                DecoderMode::Software,
            ][index.min(2)];
        },
    ),
    Entry::toggle(
        "display",
        "reference-invalidation",
        "Быстрое восстановление после потерь",
        |f| f.draft.playback.reference_invalidation,
        |f, value| f.draft.playback.reference_invalidation = value,
    )
    .hint("После потерянного пакета хост продолжает поток от последнего дошедшего кадра, без ключевого кадра (RFI). Работает, если хост это умеет"),
    Entry::toggle(
        "display",
        "vsync",
        "Вертикальная синхронизация",
        |f| f.draft.playback.vsync,
        |f, value| f.draft.playback.vsync = value,
    )
    .hint("Без разрывов кадра, ценой небольшой задержки"),
    Entry::toggle(
        "display",
        "smooth-presentation",
        "Плавный вывод кадров",
        |f| f.draft.playback.smooth_presentation,
        |f, value| f.draft.playback.smooth_presentation = value,
    )
    .hint("Каждый кадр показывается по очереди, по обновлению экрана: ровнее при неровной сети, ценой задержки на 1–3 кадра. Без разрывов кадра, как с вертикальной синхронизацией")
    .when(|_| cfg!(target_os = "macos")),
    Entry::toggle(
        "display",
        "frame-pacing",
        "Ограничивать очередь вывода одним кадром",
        |f| f.draft.playback.frame_pacing,
        |f, value| f.draft.playback.frame_pacing = value,
    )
    .when(|_| cfg!(windows)),
    Entry::toggle(
        "display",
        "keep-awake",
        "Держать дисплей активным",
        |f| f.draft.playback.keep_display_awake,
        |f, value| f.draft.playback.keep_display_awake = value,
    ),
    Entry::picker(
        "display",
        "custom-resolution",
        "Своё разрешение",
        Options::Listed(|f| {
            f.custom_resolutions()
                .iter()
                .map(|(width, height)| format!("{width} × {height}"))
                .collect()
        }),
        |f| {
            let current = (f.draft.profile.width, f.draft.profile.height);
            f.custom_resolutions()
                .iter()
                .position(|size| *size == current)
                .unwrap_or(0)
        },
        |f, index| {
            if let Some((width, height)) = f.custom_resolutions().get(index) {
                f.draft.profile.width = *width;
                f.draft.profile.height = *height;
            }
        },
    )
    .hint("Любой размер из списка, не только из профиля потока"),
    Entry::picker(
        "display",
        "custom-rate",
        "Своя частота кадров",
        Options::Listed(|f| {
            let hz = f.tr("Гц");
            f.custom_rates()
                .iter()
                .map(|fps| format!("{fps} {hz}"))
                .collect()
        }),
        |f| {
            f.custom_rates()
                .iter()
                .position(|fps| *fps == f.draft.profile.fps)
                .unwrap_or(0)
        },
        |f, index| {
            if let Some(fps) = f.custom_rates().get(index) {
                f.draft.profile.fps = *fps;
            }
        },
    ),
    Entry::toggle(
        "display",
        "auto-quit",
        "Закрывать приложение на хосте при отключении",
        |f| f.draft.playback.auto_quit,
        |f, value| f.draft.playback.auto_quit = value,
    ),
    Entry::toggle(
        "display",
        "discord",
        "Показывать трансляцию в статусе Discord",
        |f| f.draft.playback.discord_presence,
        |f, value| f.draft.playback.discord_presence = value,
    )
    .when(|f| f.discord_configured),
    Entry::choice(
        "display",
        "language",
        "Язык интерфейса",
        Options::Listed(|_| Language::all().map(|l| l.name().to_owned()).collect()),
        |f| f.draft.language.index(),
        |f, index| f.draft.language = Language::from_index(index),
    ),
    Entry::note("audio", "Раскладка звука выбирается в профиле потока."),
    Entry::toggle(
        "audio",
        "local-audio",
        "Оставлять звук на хосте",
        |f| f.draft.playback.local_audio,
        |f, value| f.draft.playback.local_audio = value,
    ),
    Entry::toggle(
        "audio",
        "mute-unfocused",
        "Отключать звук при потере фокуса",
        |f| f.draft.playback.mute_unfocused,
        |f, value| f.draft.playback.mute_unfocused = value,
    ),
    Entry::choice(
        "mouse-keyboard",
        "pointer",
        "Режим мыши",
        Options::Fixed(&["Мышь для игр", "Мышь для рабочего стола"]),
        |f| f.draft.playback.pointer as usize,
        |f, index| f.draft.playback.pointer = [Pointer::Game, Pointer::Desktop][index.min(1)],
    )
    .hint("Для игр — захват курсора, для рабочего стола — свободный курсор"),
    Entry::choice(
        "mouse-keyboard",
        "grab",
        "Захват системных сочетаний",
        Options::Fixed(&["Выкл.", "На полном экране", "В активном окне"]),
        |f| f.draft.playback.keyboard_grab as usize,
        |f, index| {
            f.draft.playback.keyboard_grab = [
                KeyboardGrab::Off,
                KeyboardGrab::Fullscreen,
                KeyboardGrab::Always,
            ][index.min(2)];
        },
    ),
    Entry::toggle(
        "mouse-keyboard",
        "swap-buttons",
        "Поменять местами левую и правую кнопки мыши",
        |f| f.draft.playback.swap_mouse_buttons,
        |f, value| f.draft.playback.swap_mouse_buttons = value,
    ),
    Entry::toggle(
        "mouse-keyboard",
        "reverse-scroll",
        "Инвертировать прокрутку",
        |f| f.draft.playback.reverse_scroll,
        |f, value| f.draft.playback.reverse_scroll = value,
    ),
    Entry::toggle(
        "gamepad",
        "nintendo",
        "Раскладка геймпада Nintendo (ABXY)",
        |f| f.draft.playback.gamepad_nintendo,
        |f, value| f.draft.playback.gamepad_nintendo = value,
    ),
    Entry::toggle(
        "gamepad",
        "gamepad-mouse",
        "Геймпад как мышь при удерживании Start",
        |f| f.draft.playback.gamepad_mouse,
        |f, value| f.draft.playback.gamepad_mouse = value,
    ),
    Entry::slider(
        "gamepad",
        "deadzone",
        "Мёртвая зона стиков, %",
        |f| f32::from(f.draft.playback.gamepad_deadzone) / 30.,
        |f| format!("{} %", f.draft.playback.gamepad_deadzone),
        |f, value| f.draft.playback.gamepad_deadzone = (value.clamp(0., 1.) * 30.).round() as u8,
    ),
    Entry::toggle(
        "gamepad",
        "gamepad-background",
        "Передавать ввод геймпада в фоне",
        |f| f.draft.playback.gamepad_unfocused,
        |f, value| f.draft.playback.gamepad_unfocused = value,
    ),
    Entry::toggle(
        "gamepad",
        "player-one",
        "Держать первый слот контроллера подключённым",
        |f| f.draft.playback.force_player_one,
        |f, value| f.draft.playback.force_player_one = value,
    ),
    Entry::toggle(
        "diagnostics",
        "record-metrics",
        "Записывать метрики сеанса в файл",
        |f| f.draft.record_metrics,
        |f, value| f.draft.record_metrics = value,
    )
    .hint("Каждый сеанс сохраняется отдельным файлом. Его можно передать для анализа."),
    Entry::toggle(
        "diagnostics",
        "show-metrics",
        "Показывать метрики при запуске потока",
        |f| f.draft.playback.show_metrics,
        |f, value| f.draft.playback.show_metrics = value,
    ),
    Entry::text("diagnostics", |_| {
        crate::player::diagnostics::directory()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|error| error.to_string())
    }),
    Entry::button("diagnostics", "open-reports", "Открыть папку отчётов"),
    Entry::button(
        "diagnostics",
        "send-reports",
        "Отправить отчёты сеансов на компьютер",
    ),
    Entry::note(
        "diagnostics",
        "Отчёт уходит на компьютер, с которым записан, и попадает в его архив диагностики. Отправленное отсюда удаляется.",
    ),
    Entry::text("diagnostics", |f| f.reports_text()).when(|f| !f.reports_text().is_empty()),
    Entry::note(
        "diagnostics",
        "Метрики поверх стрима — Ctrl + Shift + Option + S на Mac, Ctrl + Shift + Alt + S на Windows.",
    ),
];

fn text(value: impl Into<SharedString>) -> SharedString {
    value.into()
}

/// A control the pages drew sent a key no setting has: a mistake in the table.
pub(super) fn unknown(key: &str) {
    eprintln!("Setting without an entry: {key}");
}

pub(super) fn open_reports() -> Result<()> {
    let path = crate::player::diagnostics::directory()?;
    std::fs::create_dir_all(&path)?;
    #[cfg(target_os = "macos")]
    Command::new("/usr/bin/open").arg(&path).spawn()?;
    #[cfg(windows)]
    Command::new("explorer.exe").arg(&path).spawn()?;
    Ok(())
}

impl DesktopFront {
    pub(super) fn settings_sections(&self) -> Vec<SettingSection> {
        let language = self.draft.language;
        let page = |id: &str, title: &str| {
            settings::section(
                id,
                title,
                settings::items(FIELDS, id, self, language),
                language,
            )
        };
        vec![
            page("display", "Экран"),
            page("audio", "Звук"),
            page("mouse-keyboard", "Мышь и клавиатура"),
            page("gamepad", "Геймпад"),
            page("diagnostics", "Диагностика"),
            self.draft.playback.rustyshine.section(language, true, true),
            SettingSection {
                about: true,
                ..settings::section("about", "О программе", self.about(), language)
            },
        ]
    }

    fn item(&self, kind: SettingKind, key: &str, label: &str) -> SettingItem {
        SettingItem {
            kind,
            key: text(key),
            label: text(self.tr(label)),
            enabled: true,
            ..SettingItem::default()
        }
    }

    /// The version, the release check and the licence notes.
    fn about(&self) -> Vec<SettingItem> {
        let mut about = vec![self.item(SettingKind::Note, "", "")];
        about[0].label = text(format!("Rustylight {}", env!("CARGO_PKG_VERSION")));
        if self.release_feed.is_some() {
            about.push(SettingItem {
                enabled: !matches!(self.release, ReleaseStatus::Checking),
                ..self.item(SettingKind::Button, "check-updates", "Проверить обновления")
            });
            about.push(SettingItem {
                checked: !super::updates::Daily::load().off,
                ..self.item(
                    SettingKind::Toggle,
                    "daily-update-check",
                    "Проверять обновления раз в день",
                )
            });
        }
        if matches!(self.release, ReleaseStatus::Checked(Ok(Some(_)))) {
            about.push(SettingItem {
                checked: true,
                ..self.item(
                    SettingKind::Button,
                    "open-release",
                    "Открыть страницу выпуска",
                )
            });
        }
        let release = self.release_text();
        if !release.is_empty() {
            let mut note = self.note("");
            note.label = text(release);
            about.push(note);
        }
        about.push(self.note("Шрифты Fira Sans — SIL Open Font License 1.1."));
        about
    }

    fn note(&self, label: &str) -> SettingItem {
        self.item(SettingKind::Note, "", label)
    }

    /// What became of sending the session reports, in the launcher's language.
    fn reports_text(&self) -> String {
        match &self.reports {
            ReportsStatus::Idle => String::new(),
            ReportsStatus::Sending => self.tr("Отправляем отчёты…").to_owned(),
            ReportsStatus::Done(sentences) => sentences
                .iter()
                .map(|sentence| self.draft.language.message(sentence))
                .collect::<Vec<_>>()
                .join(" "),
        }
    }

    fn release_text(&self) -> String {
        match &self.release {
            ReleaseStatus::Idle => String::new(),
            ReleaseStatus::Checking => self.tr("Проверяем доступность обновления…").to_owned(),
            ReleaseStatus::Checked(Ok(None)) => {
                self.tr("Установлена актуальная версия.").to_owned()
            }
            ReleaseStatus::Checked(Ok(Some(release))) => {
                format!("{} {}", self.tr("Доступна версия"), release.version)
            }
            ReleaseStatus::Checked(Err(error)) => error.to_string(),
        }
    }
}
