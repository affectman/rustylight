//! Interface languages. Russian is the source language: every text in the Rust code and in the
//! Slint files is written in Russian, and that text is the `msgid` of the gettext catalogs in
//! `locales/<code>/LC_MESSAGES/rustylight-launcher.po`. Slint embeds the same catalogs for `@tr`
//! and build.rs embeds them for the code here, so a new language is one new file. `{}` in a
//! `msgid` stands for a value the code inserts (see [`Language::message`]).
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    collections::HashMap,
    sync::{
        OnceLock,
        atomic::{AtomicU8, Ordering},
    },
};

include!(concat!(env!("OUT_DIR"), "/catalogs.rs"));

/// An interface language: Russian (the source) or one of the embedded catalogs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct Language(u8);

/// A parsed catalog.
struct Catalog {
    code: &'static str,
    name: String,
    texts: HashMap<String, String>,
    /// Entries with `{}`, tried in order by [`Language::message`].
    templates: Vec<(String, String)>,
}

fn catalogs() -> &'static [Catalog] {
    static PARSED: OnceLock<Vec<Catalog>> = OnceLock::new();
    PARSED.get_or_init(|| {
        CATALOGS
            .iter()
            .map(|(code, source)| parse(code, source))
            .collect()
    })
}

/// Reads a gettext catalog: `msgid`/`msgstr` pairs with continuation lines, `#` comments and the
/// header entry. Untranslated (empty) entries are left out, so the source text shows instead.
fn parse(code: &'static str, source: &str) -> Catalog {
    fn unquote(line: &str) -> Option<String> {
        let inner = line.trim().strip_prefix('"')?.strip_suffix('"')?;
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => {}
            }
        }
        Some(out)
    }
    let mut entries: Vec<(Option<String>, String, String)> = Vec::new();
    let mut field = None;
    for line in source.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (keyword, rest) = match line.find(' ') {
            Some(at) if !line.starts_with('"') => (&line[..at], &line[at..]),
            _ => ("", line),
        };
        let value = unquote(rest).unwrap_or_default();
        match keyword {
            "msgctxt" => {
                entries.push((Some(value), String::new(), String::new()));
                field = None;
            }
            "msgid" => {
                // A msgid right after its msgctxt belongs to the same entry.
                if !matches!(entries.last(), Some((Some(_), id, _)) if id.is_empty()) {
                    entries.push((None, String::new(), String::new()));
                }
                if let Some(entry) = entries.last_mut() {
                    entry.1 = value;
                }
                field = Some(1);
            }
            // The singular form stands in for a catalog with plurals.
            "msgstr" | "msgstr[0]" => {
                if let Some(entry) = entries.last_mut() {
                    entry.2 = value;
                }
                field = Some(2);
            }
            "" => match (field, entries.last_mut()) {
                (Some(1), Some(entry)) => entry.1.push_str(&value),
                (Some(2), Some(entry)) => entry.2.push_str(&value),
                _ => {}
            },
            _ => field = None,
        }
    }
    let mut catalog = Catalog {
        code,
        name: code.to_owned(),
        texts: HashMap::new(),
        templates: Vec::new(),
    };
    for (context, id, text) in entries {
        if id.is_empty() {
            if let Some(name) = text
                .lines()
                .find_map(|line| line.strip_prefix("X-Language-Name:"))
            {
                catalog.name = name.trim().to_owned();
            }
            continue;
        }
        if context.is_some() || text.is_empty() {
            continue;
        }
        if id.contains("{}") {
            catalog.templates.push((id.clone(), text.clone()));
        }
        catalog.texts.insert(id, text);
    }
    catalog
}

impl Language {
    /// The source language, in which the code is written.
    pub const RUSSIAN: Self = Self(0);

    /// Every language this build has: Russian first, then the catalogs by code.
    pub fn all() -> impl Iterator<Item = Self> {
        (0..=CATALOGS.len()).map(|index| Self(index as u8))
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::all().find(|language| language.code() == code)
    }

    /// The language for a locale tag such as `ru-RU`, `en_US.UTF-8` or `zh-Hans-CN`: Russian for
    /// Russian, a catalog of the same language if this build has one, English otherwise.
    pub fn for_locale(tag: &str) -> Self {
        let primary = tag
            .split(['-', '_', '.', '@'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        Self::from_code(&primary)
            .or_else(|| Self::from_code("en"))
            .unwrap_or_default()
    }

    /// The language of the operating system's interface. A first start without saved settings
    /// speaks it; settings saved before languages were chosen this way keep Russian.
    pub fn system() -> Self {
        Self::for_locale(&sys_locale::get_locale().unwrap_or_default())
    }

    /// The position in [`Language::all`]; out of range gives Russian.
    pub fn from_index(index: usize) -> Self {
        Self::all().nth(index).unwrap_or_default()
    }

    pub fn index(self) -> usize {
        usize::from(self.0)
    }

    fn catalog(self) -> Option<&'static Catalog> {
        catalogs().get(self.index().checked_sub(1)?)
    }

    /// The BCP 47 code: `ru`, `en`, …
    pub fn code(self) -> &'static str {
        self.catalog().map_or("ru", |catalog| catalog.code)
    }

    /// The language's own name, for the language picker.
    pub fn name(self) -> &'static str {
        self.catalog().map_or("Русский", |catalog| &catalog.name)
    }

    /// The translation of one source text; the text itself when the catalog lacks it.
    pub fn text(self, source: &str) -> &str {
        match self.catalog().and_then(|catalog| catalog.texts.get(source)) {
            Some(text) => text,
            None => source,
        }
    }

    /// Whether the catalog has this source text (always for Russian).
    pub fn translates(self, source: &str) -> bool {
        self.catalog()
            .is_none_or(|catalog| catalog.texts.contains_key(source))
    }

    /// Translates a whole message: a known text, a template with its values (which are translated
    /// in turn), or an error chain `outer: inner` link by link. What is not known stays as it is,
    /// so a message never gets lost on the way.
    pub fn message(self, text: &str) -> String {
        match self.catalog() {
            Some(catalog) => translate(catalog, text, 0),
            None => text.to_owned(),
        }
    }
}

fn translate(catalog: &Catalog, text: &str, depth: u8) -> String {
    if let Some(exact) = catalog.texts.get(text) {
        return exact.clone();
    }
    // The chain before a template over the whole text: a template that ends in a value would
    // otherwise take the links after it into that value, and they would stay untranslated.
    if depth < 6 {
        for (at, _) in text.match_indices(": ") {
            if let Some(head) = known(catalog, &text[..at], depth) {
                return format!("{head}: {}", translate(catalog, &text[at + 2..], depth + 1));
            }
        }
    }
    known(catalog, text, depth).unwrap_or_else(|| text.to_owned())
}

fn known(catalog: &Catalog, text: &str, depth: u8) -> Option<String> {
    if let Some(exact) = catalog.texts.get(text) {
        return Some(exact.clone());
    }
    if depth >= 6 {
        return None;
    }
    catalog.templates.iter().find_map(|(source, target)| {
        let values = fill(source, text)?;
        let mut out = String::new();
        for (index, piece) in target.split("{}").enumerate() {
            if index > 0 {
                out.push_str(&translate(catalog, values.get(index - 1)?, depth + 1));
            }
            out.push_str(piece);
        }
        Some(out)
    })
}

/// The values a template's `{}` stand for in `text`, if `text` is that template filled in.
fn fill<'a>(template: &str, text: &'a str) -> Option<Vec<&'a str>> {
    let pieces: Vec<&str> = template.split("{}").collect();
    if pieces.len() < 2 {
        return None;
    }
    let mut rest = text.strip_prefix(pieces[0])?;
    let mut values = Vec::with_capacity(pieces.len() - 1);
    for (index, piece) in pieces[1..].iter().enumerate() {
        if index == pieces.len() - 2 {
            values.push(if piece.is_empty() {
                rest
            } else {
                rest.strip_suffix(piece)?
            });
            rest = "";
        } else {
            if piece.is_empty() {
                return None;
            }
            let at = rest.find(piece)?;
            values.push(&rest[..at]);
            rest = &rest[at + piece.len()..];
        }
    }
    rest.is_empty().then_some(values)
}

/// Settings written before the catalogs name the two first languages; they keep being written
/// that way so an older build still reads them. Other languages are stored by code.
impl Serialize for Language {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(match self.code() {
            "ru" => "russian",
            "en" => "english",
            code => code,
        })
    }
}

impl<'de> Deserialize<'de> for Language {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let stored = String::deserialize(deserializer)?;
        let code = match stored.as_str() {
            "russian" => "ru",
            "english" => "en",
            code => code,
        };
        Self::from_code(code)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown language {stored:?}")))
    }
}

/// The language of this process's messages outside the launcher's own pages: the stream window
/// (`--viewer`) sets it from the launcher's settings before anything is shown.
static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn set_current(language: Language) {
    CURRENT.store(language.0, Ordering::Relaxed);
}

pub fn current() -> Language {
    Language::from_index(usize::from(CURRENT.load(Ordering::Relaxed)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn english() -> Language {
        Language::from_code("en").expect("the English catalog is embedded")
    }

    #[test]
    fn english_covers_primary_launcher_pages_and_preserves_protocol_terms() {
        let english = english();
        assert_eq!(english.text("Компьютеры"), "Computers");
        assert_eq!(english.text("Настройки трансляции"), "Streaming settings");
        assert_eq!(english.text("Сопряжение"), "Pairing");
        assert_eq!(english.text("Запустить"), "Start");
        assert_eq!(english.text("AV1"), "AV1");
        assert_eq!(english.text("Разбудить"), "Wake");
        assert_eq!(english.text("ДОБАВИТЬ КОМПЬЮТЕР"), "ADD COMPUTER");
        assert_eq!(Language::RUSSIAN.text("Сопряжение"), "Сопряжение");
        assert_eq!((english.code(), english.name()), ("en", "English"));
        assert_eq!(Language::RUSSIAN.name(), "Русский");
    }

    #[test]
    fn whole_messages_translate_by_template_and_by_error_chain_link() {
        let english = english();
        assert_eq!(
            english.message("Компьютер завершил поток (код 0x80030023)."),
            "The computer ended the stream (code 0x80030023)."
        );
        // A template's values are messages too.
        assert_eq!(
            english.message(
                "Окно трансляции закрылось с ошибкой (код 3). Журнал: C:/logs/viewer-last.log"
            ),
            "The stream window closed with an error (code 3). Log: C:/logs/viewer-last.log"
        );
        // An error chain: known links are translated, an unknown cause stays as it is.
        assert_eq!(
            english.message("Сохранённые данные недоступны: os error 5"),
            "Saved data is unavailable: os error 5"
        );
        // A template that ends in a value does not take the next link of the chain into it:
        // the reason after the port was left in Russian.
        assert_eq!(
            english.message(
                "Компьютер 10.0.0.2:47989 недоступен. Проверьте адрес, VPN и доступ к порту 47984: Компьютер отклонил соединение. Rustyshine на нём не запущен или слушает другой порт"
            ),
            "The computer 10.0.0.2:47989 is unreachable. Check the address, the VPN and access to port 47984: The computer refused the connection. Rustyshine is not running on it or listens on another port"
        );
        assert_eq!(english.message("something else"), "something else");
        assert_eq!(
            Language::RUSSIAN.message("Сохранённые данные недоступны: x"),
            "Сохранённые данные недоступны: x"
        );
    }

    #[test]
    fn a_locale_picks_russian_its_own_catalog_or_english() {
        let english = english();
        assert_eq!(Language::for_locale("ru-RU"), Language::RUSSIAN);
        assert_eq!(Language::for_locale("ru_UA.UTF-8"), Language::RUSSIAN);
        assert_eq!(Language::for_locale("en-US"), english);
        assert_eq!(Language::for_locale("EN_gb"), english);
        // The languages of the documentation site have catalogs of their own.
        for (tag, code) in [
            ("de-DE", "de"),
            ("es_MX.UTF-8", "es"),
            ("ja-JP", "ja"),
            ("zh-Hans-CN", "zh"),
            ("zh_TW", "zh"),
        ] {
            assert_eq!(Language::for_locale(tag).code(), code, "{tag}");
        }
        // No catalog for these: English, not the source language.
        assert_eq!(Language::for_locale("fr-FR"), english);
        assert_eq!(Language::for_locale(""), english);
    }

    #[test]
    fn every_language_of_the_site_has_a_name_of_its_own() {
        let names: Vec<_> = Language::all()
            .map(|language| (language.code(), language.name()))
            .collect();
        assert_eq!(
            names,
            [
                ("ru", "Русский"),
                ("en", "English"),
                ("de", "Deutsch"),
                ("es", "Español"),
                ("ja", "日本語"),
                ("zh", "简体中文"),
            ]
        );
    }

    #[test]
    fn stored_languages_keep_their_old_names_and_new_ones_use_codes() {
        let english = english();
        assert_eq!(serde_json::to_string(&english).unwrap(), "\"english\"");
        assert_eq!(
            serde_json::to_string(&Language::RUSSIAN).unwrap(),
            "\"russian\""
        );
        assert_eq!(serde_json::from_str::<Language>("\"en\"").unwrap(), english);
        assert_eq!(
            serde_json::from_str::<Language>("\"english\"").unwrap(),
            english
        );
        assert!(serde_json::from_str::<Language>("\"klingon\"").is_err());
        assert_eq!(Language::from_index(99), Language::RUSSIAN);
        assert_eq!(Language::all().next(), Some(Language::RUSSIAN));
    }

    #[test]
    fn the_parser_reads_continuations_escapes_headers_and_skips_contexts() {
        let catalog = parse(
            "xx",
            "msgid \"\"\nmsgstr \"\"\n\"Language: xx\\n\"\n\"X-Language-Name: Test\\n\"\n\n\
             # comment\nmsgid \"Одна \"\n\"строка\"\nmsgstr \"One \\\"line\\\"\\n\"\n\n\
             msgctxt \"menu\"\nmsgid \"Файл\"\nmsgstr \"File menu\"\n\n\
             msgid \"Пусто\"\nmsgstr \"\"\n",
        );
        assert_eq!(catalog.name, "Test");
        assert_eq!(catalog.texts["Одна строка"], "One \"line\"\n");
        assert!(!catalog.texts.contains_key("Файл"));
        assert!(!catalog.texts.contains_key("Пусто"));
    }

    /// Every catalog is a full translation: the same texts as the others, the same `{}`.
    #[test]
    fn catalogs_agree_with_each_other_and_keep_their_placeholders() {
        let all: Vec<_> = catalogs().iter().collect();
        assert!(!all.is_empty());
        for catalog in &all {
            assert_ne!(
                catalog.name, catalog.code,
                "{}: X-Language-Name is missing",
                catalog.code
            );
            for (source, text) in &catalog.texts {
                assert_eq!(
                    source.matches("{}").count(),
                    text.matches("{}").count(),
                    "{}: {source:?} -> {text:?}",
                    catalog.code
                );
            }
            for other in &all {
                let missing: Vec<_> = other
                    .texts
                    .keys()
                    .filter(|source| !catalog.texts.contains_key(*source))
                    .collect();
                assert!(missing.is_empty(), "{} lacks {missing:?}", catalog.code);
            }
        }
    }

    /// Every `@tr` text of the interface is in every catalog.
    #[test]
    fn every_interface_text_is_translated() {
        let sources = [
            include_str!("../ui/app.slint"),
            include_str!("../ui/components.slint"),
            include_str!("../ui/pages.slint"),
            include_str!("../ui/theme.slint"),
            include_str!("../ui/wall.slint"),
        ];
        let mut texts = Vec::new();
        for source in sources {
            let mut rest = source;
            while let Some(at) = rest.find("@tr(\"") {
                rest = &rest[at + 5..];
                let mut text = String::new();
                let mut chars = rest.char_indices();
                while let Some((index, c)) = chars.next() {
                    match c {
                        '"' => {
                            rest = &rest[index..];
                            break;
                        }
                        '\\' => {
                            if let Some((_, escaped)) = chars.next() {
                                text.push(escaped);
                            }
                        }
                        c => text.push(c),
                    }
                }
                texts.push(text);
            }
        }
        assert!(texts.len() > 40, "the interface uses @tr");
        for language in Language::all().skip(1) {
            let missing: Vec<_> = texts
                .iter()
                .filter(|text| !language.translates(text))
                .collect();
            assert!(missing.is_empty(), "{} lacks {missing:?}", language.code());
        }
    }
}
