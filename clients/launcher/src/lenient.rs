//! Stored settings are read field by field. A value this build cannot read (an enum variant
//! written by a newer version, a wrong type, a damaged file) falls back to the default of that
//! one field instead of making the whole file unreadable. Reading never fails: the caller gets
//! the settings and the list of stored values it had to drop, so it can keep a copy of the
//! original and tell the user.
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

/// Settings read by [`from_value`] or [`from_slice`].
#[derive(Debug)]
pub struct Read<T> {
    pub value: T,
    /// JSON paths of stored values replaced by defaults, such as `playback.codec`; `$` is the
    /// whole document.
    pub dropped: Vec<String>,
}

impl<T> Read<T> {
    pub fn is_clean(&self) -> bool {
        self.dropped.is_empty()
    }
}

/// Parses stored bytes; text that is not JSON yields the defaults.
pub fn from_slice<T>(bytes: &[u8]) -> Read<T>
where
    T: Serialize + DeserializeOwned + Default,
{
    match serde_json::from_slice::<Value>(bytes) {
        Ok(stored) => from_value(&stored),
        Err(_) => Read {
            value: T::default(),
            dropped: vec!["$".into()],
        },
    }
}

pub fn from_value<T>(stored: &Value) -> Read<T>
where
    T: Serialize + DeserializeOwned + Default,
{
    if let Ok(value) = T::deserialize(stored) {
        return Read {
            value,
            dropped: vec![],
        };
    }
    let Ok(mut accepted) = serde_json::to_value(T::default()) else {
        return Read {
            value: T::default(),
            dropped: vec!["$".into()],
        };
    };
    let mut leaves = Vec::new();
    collect(&mut Vec::new(), stored, &mut leaves);
    let mut dropped = Vec::new();
    // Each stored value is tried on top of everything accepted so far; the whole document is
    // checked every time, so values that only make sense together (flattened maps, custom
    // deserializers) are judged exactly as a normal read would judge them.
    for (path, leaf) in leaves {
        let mut candidate = accepted.clone();
        place(&mut candidate, &path, leaf.clone());
        if T::deserialize(&candidate).is_ok() {
            accepted = candidate;
        } else {
            dropped.push(if path.is_empty() {
                "$".into()
            } else {
                path.join(".")
            });
        }
    }
    let value = T::deserialize(&accepted).unwrap_or_default();
    Read { value, dropped }
}

fn collect<'a>(path: &mut Vec<String>, value: &'a Value, out: &mut Vec<(Vec<String>, &'a Value)>) {
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (key, child) in map {
                path.push(key.clone());
                collect(path, child, out);
                path.pop();
            }
        }
        _ => out.push((path.clone(), value)),
    }
}

fn place(root: &mut Value, path: &[String], leaf: Value) {
    let mut node = root;
    for key in path {
        if !node.is_object() {
            *node = Value::Object(Map::new());
        }
        node = node
            .as_object_mut()
            .expect("the node was just made an object")
            .entry(key.clone())
            .or_insert(Value::Null);
    }
    *node = leaf;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Mode {
        #[default]
        Window,
        Full,
    }

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    #[serde(default)]
    struct Inner {
        mode: Mode,
        level: u8,
        name: String,
    }

    impl Default for Inner {
        fn default() -> Self {
            Self {
                mode: Mode::Window,
                level: 7,
                name: "base".into(),
            }
        }
    }

    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(default)]
    struct Outer {
        inner: Inner,
        enabled: bool,
        #[serde(flatten)]
        extra: Extra,
    }

    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(default)]
    struct Extra {
        language: Mode,
        hidden: std::collections::BTreeMap<String, Vec<i32>>,
    }

    #[test]
    fn a_clean_document_reads_without_drops() {
        let read: Read<Outer> =
            from_slice(br#"{"inner":{"mode":"full","level":3},"enabled":true,"language":"full"}"#);
        assert!(read.is_clean());
        assert_eq!(read.value.inner.mode, Mode::Full);
        assert_eq!(read.value.inner.level, 3);
        assert_eq!(read.value.inner.name, "base");
        assert!(read.value.enabled);
        assert_eq!(read.value.extra.language, Mode::Full);
    }

    #[test]
    fn one_unknown_variant_costs_only_that_field() {
        let read: Read<Outer> = from_slice(
            br#"{"inner":{"mode":"tablet","level":3,"name":"mine"},"enabled":true,"hidden":{"h":[1,2]}}"#,
        );
        assert_eq!(read.dropped, ["inner.mode"]);
        assert_eq!(read.value.inner.mode, Mode::Window);
        assert_eq!(read.value.inner.level, 3);
        assert_eq!(read.value.inner.name, "mine");
        assert!(read.value.enabled);
        assert_eq!(read.value.extra.hidden["h"], [1, 2]);
    }

    #[test]
    fn wrong_types_fall_back_per_field_including_flattened_ones() {
        let read: Read<Outer> = from_slice(
            br#"{"inner":{"level":"high"},"enabled":"yes","language":7,"hidden":{"h":[3]}}"#,
        );
        let mut dropped = read.dropped.clone();
        dropped.sort();
        assert_eq!(dropped, ["enabled", "inner.level", "language"]);
        assert_eq!(read.value.inner, Inner::default());
        assert_eq!(read.value.extra.hidden["h"], [3]);
    }

    #[test]
    fn a_value_out_of_the_type_range_is_dropped() {
        let read: Read<Outer> = from_slice(br#"{"inner":{"level":300}}"#);
        assert_eq!(read.dropped, ["inner.level"]);
        assert_eq!(read.value.inner.level, 7);
    }

    #[test]
    fn text_that_is_not_json_or_not_an_object_gives_defaults() {
        let garbage: Read<Outer> = from_slice(b"\x00\x13not json");
        assert_eq!(garbage.dropped, ["$"]);
        assert_eq!(garbage.value, Outer::default());
        let list: Read<Outer> = from_slice(b"[1,2]");
        assert_eq!(list.dropped, ["$"]);
        assert_eq!(list.value, Outer::default());
    }

    #[test]
    fn unknown_keys_from_a_newer_version_are_ignored() {
        let read: Read<Outer> = from_slice(br#"{"enabled":true,"future":{"x":1}}"#);
        assert!(read.is_clean());
        assert!(read.value.enabled);
    }
}
