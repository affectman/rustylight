//! The fonts that draw Han characters, whatever font the system names for them.
use slint::fontique_012::fontique::{
    Blob, CharmapIndex, Collection, FallbackKey, FamilyId, Script,
};
use std::{collections::HashMap, sync::OnceLock};

/// Han characters of the Chinese interface that only simplified Chinese writes this way. A
/// Japanese font lacks them.
const SIMPLIFIED: &str = "简设显页线动节换电视频输话间关语长开单连计";
/// Han characters of the Japanese interface.
const JAPANESE: &str = "日本語設定画面表示入力機能";
/// The Han characters of the names of the Chinese and the Japanese interface, which the
/// language list shows in every interface.
const LANGUAGE_NAMES: &str = "简体中文日本語";

/// Sans-serif families for simplified Chinese, and for Japanese, on Windows, macOS, Android
/// and Linux, for a system that names another font for the language (see [`follow`]).
const SIMPLIFIED_FAMILIES: &[&str] = &[
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "PingFang SC",
    "Hiragino Sans GB",
    "Noto Sans CJK SC",
    "Noto Sans SC",
    "Source Han Sans SC",
    "Source Han Sans CN",
    "WenQuanYi Micro Hei",
];
const JAPANESE_FAMILIES: &[&str] = &[
    "Yu Gothic UI",
    "Meiryo UI",
    "Hiragino Sans",
    "Hiragino Kaku Gothic ProN",
    "Noto Sans CJK JP",
    "Noto Sans JP",
    "Source Han Sans JP",
];

/// Falls back on fonts for Han characters that suit the interface in `code` (`""` for
/// Russian, the source text).
///
/// Chinese and Japanese share the Han characters, and Slint lays text out without a
/// language, so one list of fallback families serves the whole interface. The system's own
/// fallback for Han belongs to one of the two languages: on Windows a Japanese font, which
/// lacks simplified characters such as 设 and 电. Asking for zh-CN does not help: fontique
/// keeps zh-CN as the default locale of Han, in the same entry as no language at all, so
/// once anything asked without a language, zh-CN answers Yu Gothic UI on Windows too. Only
/// a launcher started in Chinese got Microsoft YaHei. A system can also name the wrong font
/// for a language: a TCL television with Android 14 (2026-12-15) lists a Japanese font of 7987
/// glyphs for zh-Hans, zh-Hant, ja and ko alike, by the PostScript name that fontique
/// follows, while Android itself draws the Noto Sans CJK at the collection index given next
/// to that name. Its Chinese interface showed a third of the characters as empty boxes, and
/// every interface the name 简体中文 with one.
///
/// So the list starts with a family that draws every Han character of the interface's own
/// language, and goes on with families for what it lacks of the language names. Fira Sans
/// has no CJK at all.
pub(super) fn follow(code: &str) {
    let han = Script::from_bytes(*b"Hani");
    let mut collection = slint::fontique_012::shared_collection();
    // What the system gives without a language, read before this function first changes it.
    static SYSTEM: OnceLock<Vec<FamilyId>> = OnceLock::new();
    let system = SYSTEM
        .get_or_init(|| {
            collection
                .fallback_families(FallbackKey::new(han, None))
                .collect()
        })
        .clone();
    let chain = fallbacks(&mut collection, code, system);
    if chain.is_empty() {
        log::warn!("No system font draws Han characters: the default fallback stays");
        return;
    }
    let names: Vec<_> = chain
        .iter()
        .filter_map(|&family| collection.family_name(family).map(str::to_owned))
        .collect();
    log::info!("Fonts for Han characters: {}", names.join(", "));
    collection.set_fallbacks(FallbackKey::new(han, None), chain.into_iter());
}

/// The fallback families for Han in the interface in `code`; `system` is what the system
/// gives without a language.
fn fallbacks(collection: &mut Collection, code: &str, system: Vec<FamilyId>) -> Vec<FamilyId> {
    let han = Script::from_bytes(*b"Hani");
    let language = |collection: &mut Collection, tag: &str, names: &[&str]| {
        let mut families: Vec<_> = collection.fallback_families((han, tag)).collect();
        families.extend(names.iter().filter_map(|name| collection.family_id(name)));
        families
    };
    let simplified = language(collection, "zh-CN", SIMPLIFIED_FAMILIES);
    let japanese = language(collection, "ja", JAPANESE_FAMILIES);
    let (own, mut candidates) = match code {
        "zh" => (SIMPLIFIED, [simplified, system, japanese].concat()),
        "ja" => (JAPANESE, [japanese, system, simplified].concat()),
        _ => (LANGUAGE_NAMES, [system, simplified, japanese].concat()),
    };
    // Then every family, plain sans-serif ones first, for a system whose fonts for Han carry
    // other names. By name, so that the choice does not change from one start to the next.
    let mut every: Vec<(bool, String, FamilyId)> = Vec::new();
    for family in collection.family_ids().collect::<Vec<_>>() {
        if let Some(name) = collection.family_name(family) {
            every.push((ornate(name), name.to_owned(), family));
        }
    }
    every.sort();
    candidates.extend(every.into_iter().map(|(_, _, family)| family));
    let mut charmaps = Charmaps {
        collection,
        loaded: HashMap::new(),
    };
    choose(own, LANGUAGE_NAMES, &candidates, |family, c| {
        charmaps.draws(family, c)
    })
}

/// Whether a family looks unlike the interface's Fira Sans: serif and monospaced faces, and
/// the Song, Ming and Kai styles of Chinese type, such as SimSun and MingLiU.
fn ornate(name: &str) -> bool {
    ["Serif", "Mono", "Song", "Sun", "Ming", "Kai"]
        .iter()
        .any(|word| name.contains(word))
}

/// The character maps of the families asked about, each loaded once.
struct Charmaps<'a> {
    collection: &'a mut Collection,
    loaded: HashMap<FamilyId, Option<(Blob<u8>, CharmapIndex)>>,
}

impl Charmaps<'_> {
    fn draws(&mut self, family: FamilyId, c: char) -> bool {
        let collection = &mut *self.collection;
        let font = self.loaded.entry(family).or_insert_with(|| {
            let family = collection.family(family)?;
            let font = family.default_font()?;
            Some((font.load(None)?, font.charmap_index()))
        });
        font.as_ref()
            .and_then(|(data, index)| index.charmap(data.as_ref()))
            .and_then(|charmap| charmap.map(c))
            .is_some_and(|glyph| glyph != 0)
    }
}

/// The families to fall back on, in the order of `candidates`: the first that draws every
/// character of `own`, then those that draw what the list still lacks of `own` and `names`.
fn choose<F: Copy + PartialEq>(
    own: &str,
    names: &str,
    candidates: &[F],
    mut draws: impl FnMut(F, char) -> bool,
) -> Vec<F> {
    let mut chain: Vec<F> = candidates
        .iter()
        .copied()
        .find(|&family| own.chars().all(|c| draws(family, c)))
        .into_iter()
        .collect();
    let mut missing: Vec<char> = Vec::new();
    for c in own.chars().chain(names.chars()) {
        if !missing.contains(&c) && !chain.iter().any(|&family| draws(family, c)) {
            missing.push(c);
        }
    }
    for &family in candidates {
        if missing.is_empty() {
            break;
        }
        if chain.contains(&family) {
            continue;
        }
        let before = missing.len();
        missing.retain(|&c| !draws(family, c));
        if missing.len() < before {
            chain.push(family);
        }
    }
    chain
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A font of the TCL television's kind: Japanese, without simplified characters.
    const JAPANESE_ONLY: &str = "体中文日本語設定画面表示入力機能";
    /// A pan-CJK font, such as Noto Sans CJK.
    const PAN_CJK: &str =
        "简设显页线动节换电视频输话间关语长开单连计体中文日本語設定画面表示入力機能";

    fn chain(own: &str, fonts: &[(&'static str, &str)]) -> Vec<&'static str> {
        let names: Vec<_> = fonts.iter().map(|(name, _)| *name).collect();
        choose(own, LANGUAGE_NAMES, &names, |family, c| {
            fonts
                .iter()
                .any(|(name, drawn)| *name == family && drawn.contains(c))
        })
    }

    #[test]
    fn the_chinese_interface_skips_a_japanese_font_named_for_chinese() {
        // The television: its font for zh-Hans is the Japanese one.
        let fonts = [("jp", JAPANESE_ONLY), ("sc", PAN_CJK)];
        assert_eq!(chain(SIMPLIFIED, &fonts), ["sc"]);
    }

    #[test]
    fn the_language_names_come_from_one_font_when_one_draws_both() {
        let fonts = [("jp", JAPANESE_ONLY), ("sc", PAN_CJK)];
        assert_eq!(chain(LANGUAGE_NAMES, &fonts), ["sc"]);
        // The system's font first when it draws them.
        let fonts = [("system", PAN_CJK), ("sc", PAN_CJK)];
        assert_eq!(chain(LANGUAGE_NAMES, &fonts), ["system"]);
    }

    #[test]
    fn the_japanese_interface_keeps_its_font_and_borrows_the_simplified_ones() {
        let fonts = [("jp", JAPANESE_ONLY), ("sc", PAN_CJK)];
        assert_eq!(chain(JAPANESE, &fonts), ["jp", "sc"]);
    }

    #[test]
    fn without_a_font_for_all_of_it_each_font_fills_what_the_others_lack() {
        let fonts = [
            ("none", "abc"),
            ("jp", JAPANESE_ONLY),
            ("simplified", "简设显"),
        ];
        assert_eq!(chain(SIMPLIFIED, &fonts), ["jp", "simplified"]);
        assert!(chain(SIMPLIFIED, &[("none", "abc")]).is_empty());
    }

    #[test]
    fn plain_sans_serif_faces_are_tried_before_song_ming_and_serif_ones() {
        for plain in [
            "Microsoft YaHei UI",
            "Noto Sans CJK SC",
            "Yu Gothic UI",
            "Meiryo",
        ] {
            assert!(!ornate(plain), "{plain}");
        }
        for ornate_face in [
            "NSimSun",
            "SimSun",
            "MingLiU",
            "KaiTi",
            "Noto Serif CJK SC",
            "Noto Sans Mono CJK SC",
        ] {
            assert!(ornate(ornate_face), "{ornate_face}");
        }
    }

    /// Whatever fonts the system has: a Han character of an interface that some font draws is
    /// drawn by the list for that interface.
    #[test]
    fn the_fallbacks_draw_what_the_system_can() {
        use slint::fontique_012::fontique::CollectionOptions;
        let mut collection = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: true,
        });
        let han = Script::from_bytes(*b"Hani");
        let system: Vec<_> = collection
            .fallback_families(FallbackKey::new(han, None))
            .collect();
        let every: Vec<FamilyId> = collection.family_ids().collect();
        for (code, own) in [("zh", SIMPLIFIED), ("ja", JAPANESE), ("", LANGUAGE_NAMES)] {
            let chain = fallbacks(&mut collection, code, system.clone());
            let mut charmaps = Charmaps {
                collection: &mut collection,
                loaded: HashMap::new(),
            };
            for c in own.chars().chain(LANGUAGE_NAMES.chars()) {
                if every.iter().any(|&family| charmaps.draws(family, c)) {
                    assert!(
                        chain.iter().any(|&family| charmaps.draws(family, c)),
                        "{c} is drawn by a system font but not by the fallbacks for {code:?}"
                    );
                }
            }
        }
    }
}
