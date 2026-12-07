//! Every Cyrillic text a user can see is in every catalog of `clients/launcher/locales`: the
//! literal is the msgid, with `{}` where it has format arguments. Text that only reaches logs,
//! panics or files (`eprintln!`, `log::*`, `expect`, `write!`) is skipped, and so are tests.
use rustylight_launcher::locale::Language;

/// The crates whose text can reach a user, relative to the workspace root.
const ROOTS: &[&str] = &[
    "core/app/src",
    "core/host/src",
    "core/stream/src",
    "clients/launcher/src",
    "clients/desktop/src",
    "clients/android/jni/src",
    "clients/tv/src",
    "clients/webos/src",
];

/// Scanned by no one: this test, with its Cyrillic fixtures.
const SKIPPED: &[&str] = &["clients/desktop/src/locale_coverage.rs"];

/// Test-only modules kept in their own file (`tests.rs`, `lifecycle_tests.rs`, `tests/`).
fn test_only(path: &std::path::Path) -> bool {
    path.components().any(|part| part.as_os_str() == "tests")
        || path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| stem == "tests" || stem.ends_with("_tests"))
}

fn collect(directory: &std::path::Path, root: &std::path::Path, out: &mut Vec<(String, String)>) {
    let mut entries: Vec<_> = std::fs::read_dir(directory)
        .unwrap_or_else(|error| panic!("{}: {error}", directory.display()))
        .map(|entry| entry.expect("directory entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect(&path, root, out);
            continue;
        }
        if path.extension().is_none_or(|extension| extension != "rs") {
            continue;
        }
        let relative = path.strip_prefix(root).expect("a path under the workspace");
        let name = relative.to_string_lossy().replace('\\', "/");
        if test_only(relative) || SKIPPED.contains(&name.as_str()) {
            continue;
        }
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        out.push((name, source));
    }
}

/// Every Rust source of the crates in [`ROOTS`], found on disk: a file that is added, moved or
/// split is covered without being listed here.
fn sources() -> Vec<(String, String)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = root.canonicalize().expect("the workspace root");
    let mut out = Vec::new();
    for crate_root in ROOTS {
        collect(&root.join(crate_root), &root, &mut out);
    }
    out
}

/// Calls whose text never reaches a user's screen.
const UNSEEN: &[&str] = &[
    "println!",
    "eprintln!",
    "print!",
    "eprint!",
    "warn!",
    "error!",
    "info!",
    "debug!",
    "trace!",
    "panic!",
    "unreachable!",
    "assert!",
    "assert_eq!",
    "debug_assert!",
    "expect",
    "write!",
    "writeln!",
];

/// A string literal: where it starts, its text after escapes, and whether it was raw.
struct Literal {
    at: usize,
    line: usize,
    text: String,
}

/// The source with comments and literal contents blanked out, and the literals themselves.
fn scan(source: &str) -> (Vec<u8>, Vec<Literal>) {
    let bytes = source.as_bytes();
    let mut mask = bytes.to_vec();
    let mut literals = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    mask[i] = b' ';
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    mask[i] = b' ';
                    i += 1;
                }
                mask[i] = b' ';
                if i + 1 < bytes.len() {
                    mask[i + 1] = b' ';
                }
                i += 2;
            }
            b'\'' => {
                // A char literal ('x', '\n', '"') or a lifetime ('a).
                if bytes.get(i + 1) == Some(&b'\\') {
                    let end = source[i + 2..]
                        .find('\'')
                        .map_or(bytes.len(), |n| i + 2 + n);
                    mask[i..=end.min(bytes.len() - 1)].fill(b' ');
                    i = end + 1;
                } else if let Some(c) = source[i + 1..].chars().next()
                    && source[i + 1 + c.len_utf8()..].starts_with('\'')
                {
                    let end = i + 1 + c.len_utf8();
                    mask[i..=end].fill(b' ');
                    i = end + 1;
                } else {
                    i += 1;
                }
            }
            b'r' if (bytes.get(i + 1) == Some(&b'"') || bytes.get(i + 1) == Some(&b'#'))
                && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_')) =>
            {
                let hashes = bytes[i + 1..].iter().take_while(|&&b| b == b'#').count();
                if bytes.get(i + 1 + hashes) != Some(&b'"') {
                    i += 1;
                    continue;
                }
                let close = format!("\"{}", "#".repeat(hashes));
                let start = i + 2 + hashes;
                let end = source[start..]
                    .find(&close)
                    .map_or(bytes.len(), |n| start + n);
                literals.push(Literal {
                    at: i,
                    line: source[..i].matches('\n').count() + 1,
                    text: source[start..end].to_owned(),
                });
                mask[start..end].fill(b' ');
                i = end + close.len();
            }
            b'"' => {
                let start = i + 1;
                let mut j = start;
                let mut text = String::new();
                while j < bytes.len() && bytes[j] != b'"' {
                    if bytes[j] == b'\\' {
                        let next = source[j + 1..].chars().next().unwrap_or(' ');
                        match next {
                            'n' => text.push('\n'),
                            't' => text.push('\t'),
                            '\\' => text.push('\\'),
                            '"' => text.push('"'),
                            '\'' => text.push('\''),
                            '0' => text.push('\0'),
                            '\n' | '\r' => {
                                // A line continuation drops the break and the next indent.
                                let rest = &source[j + 1..];
                                let skipped = rest.len() - rest.trim_start().len();
                                j += 1 + skipped;
                                continue;
                            }
                            'u' => {
                                let close = source[j..].find('}').map_or(j, |n| j + n);
                                let hex = &source[j + 3..close];
                                if let Some(c) =
                                    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                                {
                                    text.push(c);
                                }
                                j = close + 1;
                                continue;
                            }
                            other => text.push(other),
                        }
                        j += 1 + next.len_utf8();
                        continue;
                    }
                    let c = source[j..].chars().next().unwrap_or(' ');
                    text.push(c);
                    j += c.len_utf8();
                }
                literals.push(Literal {
                    at: i,
                    line: source[..i].matches('\n').count() + 1,
                    text,
                });
                mask[start..j.min(bytes.len())].fill(b' ');
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    (mask, literals)
}

/// The names of the calls around position `at`, innermost first, up to the statement.
fn enclosing(mask: &[u8], at: usize) -> Vec<String> {
    let mut names = Vec::new();
    let mut depth = 0usize;
    let mut i = at;
    while i > 0 {
        i -= 1;
        match mask[i] {
            b')' | b']' | b'}' => depth += 1,
            b'(' | b'[' if depth == 0 => {
                let mut end = i;
                while end > 0 && mask[end - 1].is_ascii_whitespace() {
                    end -= 1;
                }
                let mut start = end;
                while start > 0
                    && (mask[start - 1].is_ascii_alphanumeric()
                        || matches!(mask[start - 1], b'_' | b'!' | b':' | b'.'))
                {
                    start -= 1;
                }
                names.push(String::from_utf8_lossy(&mask[start..end]).into_owned());
            }
            b'(' | b'[' => depth -= 1,
            b'{' if depth == 0 => break,
            b'{' => depth -= 1,
            b';' if depth == 0 => break,
            _ => {}
        }
    }
    names
}

/// `{name}`, `{0}`, `{:?}` and `{value:08x}` become `{}`; `{{` and `}}` become braces.
fn normalize(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                for c in chars.by_ref() {
                    if c == '}' {
                        break;
                    }
                }
                out.push_str("{}");
            }
            c => out.push(c),
        }
    }
    out
}

fn cyrillic(text: &str) -> bool {
    text.chars().any(|c| ('\u{400}'..='\u{4ff}').contains(&c))
}

#[test]
fn every_visible_russian_text_has_an_english_translation() {
    let mut missing = Vec::new();
    let sources = sources();
    assert!(
        sources.len() >= 55,
        "only {} sources found: the scan lost a crate",
        sources.len()
    );
    for (name, source) in &sources {
        let code = source
            .find("#[cfg(test)]\nmod tests")
            .or_else(|| source.find("#[cfg(test)]\r\nmod tests"))
            .map_or(source.as_str(), |end| &source[..end]);
        let (mask, literals) = scan(code);
        for literal in literals {
            if !cyrillic(&literal.text) {
                continue;
            }
            let calls = enclosing(&mask, literal.at);
            if calls
                .iter()
                .any(|call| UNSEEN.iter().any(|unseen| call.ends_with(unseen)))
            {
                continue;
            }
            let text = normalize(&literal.text);
            // Language names are shown in their own language.
            if Language::all().any(|language| language.name() == text) {
                continue;
            }
            for language in Language::all().skip(1) {
                if !language.translates(&text) {
                    missing.push(format!(
                        "{}: {name}:{}: {text:?}",
                        language.code(),
                        literal.line
                    ));
                }
            }
        }
    }
    assert!(
        missing.is_empty(),
        "{} texts missing from the catalogs in clients/launcher/locales:\n{}",
        missing.len(),
        missing.join("\n")
    );
}

#[test]
fn the_scanner_finds_what_users_see_and_skips_logs() {
    let source = "fn f() {\n    eprintln!(\"лог {x}\");\n    bail!(\"Ошибка {code:08x}\");\n    // \"комментарий\"\n    let c = '\"';\n    show(r#\"сырой\"#, \"a\\\"б\\\n        в\");\n}\n";
    let (mask, literals) = scan(source);
    let seen: Vec<_> = literals
        .iter()
        .filter(|literal| cyrillic(&literal.text))
        .map(|literal| {
            (
                normalize(&literal.text),
                enclosing(&mask, literal.at)
                    .first()
                    .cloned()
                    .unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("лог {}".to_owned(), "eprintln!".to_owned()),
            ("Ошибка {}".to_owned(), "bail!".to_owned()),
            ("сырой".to_owned(), "show".to_owned()),
            ("a\"бв".to_owned(), "show".to_owned()),
        ]
    );
}
