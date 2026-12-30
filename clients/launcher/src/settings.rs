//! One entry per setting, shared by every platform's settings pages.
//!
//! A platform lists its settings once, as [`Field`]s. The same entry draws the control and
//! applies the change, so a key cannot be shown without being handled, and a page is the
//! entries of its section in the order they are listed. `F` is whatever the platform's
//! functions need to see: usually its `Front`, with the draft of the settings in it.
use crate::{SettingItem, SettingKind, SettingSection, locale::Language};
use slint::{ModelRc, SharedString, VecModel};
use std::borrow::Cow;

/// The options of a choice.
pub enum Options<F> {
    /// The same everywhere; translated when shown.
    Fixed(&'static [&'static str]),
    /// Built from what the device can do; shown as they are.
    Listed(fn(&F) -> Vec<String>),
}

/// How a setting is shown and changed.
pub enum Control<F> {
    Toggle {
        get: fn(&F) -> bool,
        set: fn(&mut F, bool),
    },
    /// A few options side by side, or (`picker`) a list to open.
    Choice {
        picker: bool,
        options: Options<F>,
        get: fn(&F) -> usize,
        set: fn(&mut F, usize),
    },
    /// A position from 0 to 1 and the value it stands for.
    Slider {
        get: fn(&F) -> f32,
        text: fn(&F) -> String,
        set: fn(&mut F, f32),
    },
    /// The platform's `Front::action` gets the key.
    Button,
    /// A line of text: the label.
    Note,
    /// A line of text the platform builds.
    Text(fn(&F) -> String),
}

/// One setting, or a note or button among them.
pub struct Field<F> {
    /// The id of the page section it belongs to.
    pub section: &'static str,
    pub key: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub control: Control<F>,
    /// Whether this device shows it at all.
    pub shown: fn(&F) -> bool,
}

impl<F> Field<F> {
    const fn new(
        section: &'static str,
        key: &'static str,
        label: &'static str,
        control: Control<F>,
    ) -> Self {
        Self {
            section,
            key,
            label,
            hint: "",
            control,
            shown: |_| true,
        }
    }

    pub const fn toggle(
        section: &'static str,
        key: &'static str,
        label: &'static str,
        get: fn(&F) -> bool,
        set: fn(&mut F, bool),
    ) -> Self {
        Self::new(section, key, label, Control::Toggle { get, set })
    }

    pub const fn choice(
        section: &'static str,
        key: &'static str,
        label: &'static str,
        options: Options<F>,
        get: fn(&F) -> usize,
        set: fn(&mut F, usize),
    ) -> Self {
        let control = Control::Choice {
            picker: false,
            options,
            get,
            set,
        };
        Self::new(section, key, label, control)
    }

    /// A choice shown as a list to open.
    pub const fn picker(
        section: &'static str,
        key: &'static str,
        label: &'static str,
        options: Options<F>,
        get: fn(&F) -> usize,
        set: fn(&mut F, usize),
    ) -> Self {
        let control = Control::Choice {
            picker: true,
            options,
            get,
            set,
        };
        Self::new(section, key, label, control)
    }

    pub const fn slider(
        section: &'static str,
        key: &'static str,
        label: &'static str,
        get: fn(&F) -> f32,
        text: fn(&F) -> String,
        set: fn(&mut F, f32),
    ) -> Self {
        Self::new(section, key, label, Control::Slider { get, text, set })
    }

    pub const fn button(section: &'static str, key: &'static str, label: &'static str) -> Self {
        Self::new(section, key, label, Control::Button)
    }

    pub const fn note(section: &'static str, label: &'static str) -> Self {
        Self::new(section, "", label, Control::Note)
    }

    pub const fn text(section: &'static str, build: fn(&F) -> String) -> Self {
        Self::new(section, "", "", Control::Text(build))
    }

    /// Adds the line under the label.
    pub const fn hint(mut self, hint: &'static str) -> Self {
        self.hint = hint;
        self
    }

    /// Shows the entry only where `shown` says so.
    pub const fn when(mut self, shown: fn(&F) -> bool) -> Self {
        self.shown = shown;
        self
    }

    /// The control as the page draws it now.
    pub fn item(&self, front: &F, language: Language) -> SettingItem {
        let translated = |source: &str| -> SharedString {
            if source.is_empty() {
                SharedString::new()
            } else {
                shortcut_names(language.text(source), cfg!(target_os = "macos"))
                    .as_ref()
                    .into()
            }
        };
        let mut item = SettingItem {
            kind: SettingKind::Note,
            key: self.key.into(),
            label: translated(self.label),
            hint: translated(self.hint),
            enabled: true,
            ..SettingItem::default()
        };
        match &self.control {
            Control::Toggle { get, .. } => {
                item.kind = SettingKind::Toggle;
                item.checked = get(front);
            }
            Control::Choice {
                picker,
                options,
                get,
                ..
            } => {
                item.kind = if *picker {
                    SettingKind::Picker
                } else {
                    SettingKind::Choice
                };
                let options: Vec<SharedString> = match options {
                    Options::Fixed(options) => options.iter().map(|o| translated(o)).collect(),
                    Options::Listed(list) => list(front).into_iter().map(Into::into).collect(),
                };
                item.options = ModelRc::new(VecModel::from(options));
                item.selected = get(front) as i32;
            }
            Control::Slider { get, text, .. } => {
                item.kind = SettingKind::Slider;
                item.value = get(front);
                item.value_text = text(front).into();
            }
            Control::Button => item.kind = SettingKind::Button,
            Control::Note => {}
            Control::Text(build) => item.label = build(front).into(),
        }
        item
    }
}

/// Texts name shortcuts with Alt; the Mac keyboard calls that key Option.
fn shortcut_names(text: &str, mac: bool) -> Cow<'_, str> {
    const ALT: &str = " + Alt + ";
    if mac && text.contains(ALT) {
        Cow::Owned(text.replace(ALT, " + Option + "))
    } else {
        Cow::Borrowed(text)
    }
}

/// The entries of `section` this device shows, in the order they are listed.
pub fn items<F>(
    fields: &[Field<F>],
    section: &str,
    front: &F,
    language: Language,
) -> Vec<SettingItem> {
    fields
        .iter()
        .filter(|field| field.section == section && (field.shown)(front))
        .map(|field| field.item(front, language))
        .collect()
}

/// A page section made of `items`.
pub fn section(
    id: &str,
    title: &str,
    items: Vec<SettingItem>,
    language: Language,
) -> SettingSection {
    SettingSection {
        id: id.into(),
        title: language.text(title).into(),
        about: false,
        items: ModelRc::new(VecModel::from(items)),
        first_field: SharedString::new(),
    }
}

fn find<'a, F>(fields: &'a [Field<F>], key: &str) -> Option<&'a Field<F>> {
    // Notes and built texts have no key; an empty key matches none of them.
    fields
        .iter()
        .find(|field| !key.is_empty() && field.key == key)
}

/// Applies a toggle. False when no toggle has this key.
pub fn set_flag<F>(fields: &[Field<F>], front: &mut F, key: &str, value: bool) -> bool {
    match find(fields, key).map(|field| &field.control) {
        Some(Control::Toggle { set, .. }) => {
            set(front, value);
            true
        }
        _ => false,
    }
}

/// Applies a choice by the index of its option. False when no choice has this key.
pub fn set_choice<F>(fields: &[Field<F>], front: &mut F, key: &str, index: usize) -> bool {
    match find(fields, key).map(|field| &field.control) {
        Some(Control::Choice { set, .. }) => {
            set(front, index);
            true
        }
        _ => false,
    }
}

/// Applies a slider position from 0 to 1. False when no slider has this key.
pub fn set_level<F>(fields: &[Field<F>], front: &mut F, key: &str, value: f32) -> bool {
    match find(fields, key).map(|field| &field.control) {
        Some(Control::Slider { set, .. }) => {
            set(front, value);
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::Model;

    #[derive(Default)]
    struct Draft {
        vsync: bool,
        mode: usize,
        level: f32,
        tv: bool,
    }

    type Entry = Field<Draft>;

    const FIELDS: &[Field<Draft>] = &[
        Entry::toggle(
            "display",
            "vsync",
            "Вертикальная синхронизация",
            |d| d.vsync,
            |d, v| d.vsync = v,
        )
        .hint("Без разрывов кадра, ценой небольшой задержки"),
        Entry::choice(
            "display",
            "mode",
            "Окно трансляции",
            Options::Fixed(&["Окно", "Без рамки"]),
            |d| d.mode,
            |d, index| d.mode = index.min(1),
        ),
        Entry::picker(
            "display",
            "rate",
            "Своя частота кадров",
            Options::Listed(|_| vec!["60".into(), "120".into()]),
            |_| 1,
            |_, _| {},
        ),
        Entry::slider(
            "input",
            "level",
            "Мёртвая зона стиков, %",
            |d| d.level,
            |d| format!("{} %", (d.level * 30.).round()),
            |d, v| d.level = v,
        ),
        Entry::toggle(
            "input",
            "remote",
            "Пульт управляет курсором",
            |_| false,
            |_, _| {},
        )
        .when(|d| d.tv),
        Entry::note("input", "Раскладка звука выбирается в профиле потока."),
        Entry::text("input", |d| format!("mode {}", d.mode)),
        Entry::button("input", "open", "Открыть папку отчётов"),
    ];

    #[test]
    fn an_entry_draws_its_control_and_applies_its_change() {
        let mut draft = Draft::default();
        let english = Language::from_code("en").unwrap();
        assert!(set_flag(FIELDS, &mut draft, "vsync", true));
        assert!(set_choice(FIELDS, &mut draft, "mode", 7));
        assert!(set_level(FIELDS, &mut draft, "level", 0.5));
        let display = items(FIELDS, "display", &draft, english);
        assert_eq!(display.len(), 3);
        assert_eq!(display[0].kind, SettingKind::Toggle);
        assert!(display[0].checked && !display[0].hint.is_empty());
        assert_eq!(display[1].kind, SettingKind::Choice);
        assert_eq!(display[1].selected, 1);
        assert_eq!(display[1].options.row_count(), 2);
        // Fixed options are translated; listed ones are shown as they are.
        assert_ne!(display[1].options.row_data(0).unwrap(), "Окно");
        assert_eq!(display[2].kind, SettingKind::Picker);
        assert_eq!(display[2].options.row_data(1).unwrap(), "120");
        let input = items(FIELDS, "input", &draft, english);
        assert_eq!(input[0].kind, SettingKind::Slider);
        assert_eq!(input[0].value_text, "15 %");
    }

    #[test]
    fn shortcuts_are_named_as_on_the_keyboard() {
        let text = "Menu: Ctrl + Shift + Alt + O, list: Ctrl + Shift + Alt + H. Alt stays.";
        assert_eq!(shortcut_names(text, false), text);
        assert_eq!(
            shortcut_names(text, true),
            "Menu: Ctrl + Shift + Option + O, list: Ctrl + Shift + Option + H. Alt stays."
        );
    }

    #[test]
    fn a_key_reaches_only_the_control_of_its_kind() {
        let mut draft = Draft::default();
        assert!(!set_flag(FIELDS, &mut draft, "mode", true));
        assert!(!set_choice(FIELDS, &mut draft, "vsync", 1));
        assert!(!set_level(FIELDS, &mut draft, "open", 1.));
        assert!(!set_flag(FIELDS, &mut draft, "unknown", true));
        // Notes have no key, and an empty key is nobody's.
        assert!(!set_flag(FIELDS, &mut draft, "", true));
        assert!(!draft.vsync && draft.mode == 0);
    }

    #[test]
    fn an_entry_is_shown_only_where_it_applies() {
        let russian = Language::from_index(0);
        let mut draft = Draft::default();
        let keys = |draft: &Draft| -> Vec<String> {
            items(FIELDS, "input", draft, russian)
                .iter()
                .map(|item| item.key.to_string())
                .collect()
        };
        assert_eq!(keys(&draft), ["level", "", "", "open"]);
        draft.tv = true;
        assert_eq!(keys(&draft), ["level", "remote", "", "", "open"]);
        let input = items(FIELDS, "input", &draft, russian);
        assert_eq!(input[2].kind, SettingKind::Note);
        assert_eq!(input[3].label, "mode 0");
        assert_eq!(input[4].kind, SettingKind::Button);
    }
}
