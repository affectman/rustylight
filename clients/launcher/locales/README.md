# Interface languages

Every client (desktop launcher and stream window, Android launcher, player and TV) takes its
texts from these gettext catalogs:

```
locales/<code>/LC_MESSAGES/rustylight-launcher.po
```

Russian is the source language. The code and the Slint files write texts in Russian (`@tr("…")`
in `.slint`, `language.text("…")` / `tr("…")` in Rust and Kotlin), and that Russian text is the
`msgid`. A catalog's `msgstr` is the translation. `{}` stands for a value the code inserts (a
name, a number, an error); keep their number and order.

## Adding a language

1. Copy `en/` to `<code>/` (a BCP 47 code: `de`, `es`, `pt-BR`, …).
2. In the header set `Language: <code>` and `X-Language-Name:` to the language's own name
   (`Deutsch`); the language picker shows it.
3. Translate every `msgstr`. Poedit, Weblate and other gettext tools open the file as is.
4. Run the checks. No code changes are needed: `clients/launcher/build.rs` embeds every catalog
   for Slint and Rust, and Gradle packs the folder into the APK for the Kotlin player.

## Checks

- `cargo test -p rustylight-launcher locale` — every catalog has the same texts as the others,
  the same `{}`, and every `@tr` text of the interface.
- `cargo test -p rustylight locale_coverage` — every Russian text the Rust code can show (errors,
  notices, dialogs, the Android JNI layer) is in every catalog. Log lines are not translated.
- `gradlew :app:testDebugUnitTest` (`TrTest`) — the same for the Kotlin player.

A new text in the code fails these tests until it is added to every catalog.

## How messages are matched

An error from the client core is often a chain such as `Не удалось открыть файл: <cause>`, and
many messages carry values. `Language::message` (Rust) and `Tr.message` (Kotlin) translate a
whole text in this order: the exact text, a template with `{}` whose values are translated in
turn, then the chain link by link at each `": "`. Anything unknown stays as it is.

Settings keep the first two languages as `"russian"` and `"english"`, so older builds still read
them; other languages are stored by code.
