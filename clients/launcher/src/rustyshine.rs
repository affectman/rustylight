//! Client switches for the Rustyshine extensions, shared by every platform's settings.
//! The host decides what it offers; these choose what this client enables.
use crate::{
    SettingSection,
    locale::Language,
    settings::{self, Field},
};
use rustylight_app::extensions as ext;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtensionPrefs {
    pub adaptive_bitrate: bool,
    pub clipboard: bool,
    pub latency_probe: bool,
    pub display_select: bool,
    pub microphone: bool,
    /// Turn the microphone on as soon as a stream starts, instead of waiting for the shortcut.
    pub microphone_auto: bool,
}

impl Default for ExtensionPrefs {
    fn default() -> Self {
        Self {
            adaptive_bitrate: true,
            clipboard: true,
            latency_probe: true,
            display_select: true,
            // Capturing the microphone needs the user's intent.
            microphone: false,
            microphone_auto: false,
        }
    }
}

const SECTION: &str = "rustyshine";

type Entry = Field<ExtensionPrefs>;

/// The switches as a platform shows them. `microphone` is false where the platform cannot
/// capture yet; `hotkeys` says whether the stream window has shortcuts to name in the hints.
fn fields(microphone: bool, hotkeys: bool) -> Vec<Entry> {
    let desktop = hotkeys && cfg!(any(windows, target_os = "macos"));
    let mut fields = vec![
        Entry::note(
            SECTION,
            "Работают с хостом Rustyshine, если он их разрешает. С Sunshine поток прежний.",
        ),
        Entry::toggle(
            SECTION,
            "rs-adaptive-bitrate",
            "Адаптивный битрейт",
            |prefs| prefs.adaptive_bitrate,
            |prefs, on| prefs.adaptive_bitrate = on,
        )
        .hint("При потерях хост снижает битрейт и плавно возвращает его"),
        Entry::toggle(
            SECTION,
            "rs-clipboard",
            "Общий буфер обмена",
            |prefs| prefs.clipboard,
            |prefs, on| prefs.clipboard = on,
        )
        .hint(if desktop {
            "Текст и изображения передаются между клиентом и хостом"
        } else {
            "Скопированный текст передаётся между клиентом и хостом"
        }),
        Entry::toggle(
            SECTION,
            "rs-latency",
            "Замер задержки ввода",
            |prefs| prefs.latency_probe,
            |prefs, on| prefs.latency_probe = on,
        )
        .hint("Время от нажатия до первого изменившегося кадра — в метриках"),
        Entry::toggle(
            SECTION,
            "rs-displays",
            "Выбор экрана хоста",
            |prefs| prefs.display_select,
            |prefs, on| prefs.display_select = on,
        )
        .hint(if hotkeys {
            "Переключение мониторов хоста — Ctrl + Shift + Alt + N"
        } else {
            "Переключение мониторов хоста из меню трансляции"
        }),
    ];
    if desktop {
        fields.push(Entry::note(
            SECTION,
            "Передача файлов во время сеанса — Ctrl + Shift + Alt + B",
        ));
    }
    if microphone {
        fields.push(
            Entry::toggle(
                SECTION,
                "rs-microphone",
                "Микрофон на хост",
                |prefs| prefs.microphone,
                |prefs, on| prefs.microphone = on,
            )
            .hint(if hotkeys {
                "Разрешает передачу голоса. Сам микрофон включается во время трансляции — Ctrl + Shift + Alt + U"
            } else {
                "Разрешает передачу голоса. Сам микрофон включается в меню трансляции"
            }),
        );
    }
    // Only the desktop stream window acts on it; the others store the bit mask alone.
    if microphone && hotkeys {
        fields.push(
            Entry::toggle(
                SECTION,
                "rs-microphone-auto",
                "Включать микрофон при старте трансляции",
                |prefs| prefs.microphone_auto,
                |prefs, on| prefs.microphone_auto = on,
            )
            .hint("Голос передаётся сразу, без сочетания клавиш")
            .when(|prefs| prefs.microphone),
        );
    }
    fields
}

impl ExtensionPrefs {
    /// The `x-rs-general.extensions` bits to request. Session takeover is always
    /// requested so this client learns when another device continues its game.
    pub fn mask(self) -> u32 {
        [
            (self.adaptive_bitrate, ext::ADAPTIVE_BITRATE),
            (self.clipboard, ext::CLIPBOARD),
            (self.latency_probe, ext::LATENCY_PROBE),
            (true, ext::SESSION_TAKEOVER),
            (self.display_select, ext::DISPLAY_SELECT),
            (self.microphone, ext::MICROPHONE),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .fold(0, |mask, (_, bit)| mask | bit)
    }

    /// Platforms that store the request as a bit mask (Android settings).
    pub fn from_mask(mask: u32) -> Self {
        Self {
            adaptive_bitrate: mask & ext::ADAPTIVE_BITRATE != 0,
            clipboard: mask & ext::CLIPBOARD != 0,
            latency_probe: mask & ext::LATENCY_PROBE != 0,
            display_select: mask & ext::DISPLAY_SELECT != 0,
            microphone: mask & ext::MICROPHONE != 0,
            microphone_auto: false,
        }
    }

    /// Whether a stream starts with the microphone on. Never without the switch that allows it.
    pub fn starts_microphone(self) -> bool {
        self.microphone && self.microphone_auto
    }

    /// Apply a toggle from [`Self::section`]. False when the key belongs elsewhere.
    pub fn set_flag(&mut self, key: &str, value: bool) -> bool {
        settings::set_flag(&fields(true, true), self, key, value)
    }

    /// The settings section. `microphone` is false where the platform cannot capture yet.
    pub fn section(self, language: Language, microphone: bool, hotkeys: bool) -> SettingSection {
        let items = settings::items(&fields(microphone, hotkeys), SECTION, &self, language);
        settings::section(SECTION, "Возможности Rustyshine", items, language)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_follows_toggles_and_always_listens_for_takeover() {
        let mut prefs = ExtensionPrefs::default();
        assert_eq!(
            prefs.mask(),
            ext::ADAPTIVE_BITRATE
                | ext::CLIPBOARD
                | ext::LATENCY_PROBE
                | ext::SESSION_TAKEOVER
                | ext::DISPLAY_SELECT,
        );
        assert!(prefs.set_flag("rs-clipboard", false));
        assert!(prefs.set_flag("rs-microphone", true));
        assert!(!prefs.set_flag("vsync", true));
        assert_eq!(prefs.mask() & ext::CLIPBOARD, 0);
        assert_ne!(prefs.mask() & ext::MICROPHONE, 0);
        let none = ExtensionPrefs {
            adaptive_bitrate: false,
            clipboard: false,
            latency_probe: false,
            display_select: false,
            microphone: false,
            microphone_auto: false,
        };
        assert_eq!(none.mask(), ext::SESSION_TAKEOVER);
        assert_eq!(ExtensionPrefs::from_mask(prefs.mask()), prefs);
    }

    #[test]
    fn a_stream_starts_with_the_microphone_on_only_by_choice() {
        let keys = |prefs: ExtensionPrefs, hotkeys: bool| -> Vec<String> {
            settings::items(
                &fields(true, hotkeys),
                SECTION,
                &prefs,
                Language::from_index(0),
            )
            .iter()
            .map(|item| item.key.to_string())
            .collect()
        };
        let auto = "rs-microphone-auto".to_owned();
        let mut prefs = ExtensionPrefs::default();
        assert!(!prefs.starts_microphone());
        assert!(!keys(prefs, true).contains(&auto));

        assert!(prefs.set_flag("rs-microphone", true));
        assert!(!prefs.starts_microphone());
        assert!(keys(prefs, true).contains(&auto));
        // Platforms without a stream window of their own have no such switch.
        assert!(!keys(prefs, false).contains(&auto));

        assert!(prefs.set_flag("rs-microphone-auto", true));
        assert!(prefs.starts_microphone());
        assert!(prefs.set_flag("rs-microphone", false));
        assert!(!prefs.starts_microphone());
        assert_eq!(prefs.mask() & ext::MICROPHONE, 0);
    }

    #[test]
    fn settings_saved_before_the_switch_keep_the_microphone_off_at_the_start() {
        let saved: ExtensionPrefs = serde_json::from_str(r#"{"microphone":true}"#).unwrap();
        assert!(saved.microphone && !saved.starts_microphone());
    }
}
