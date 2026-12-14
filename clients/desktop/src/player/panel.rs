//! Text of the panel over the stream: the shortcut list and what goes with the metrics.

/// A stream shortcut as this platform writes it: the Mac keyboard calls Alt "Option".
pub(super) fn chord(key: char) -> String {
    let alt = if cfg!(target_os = "macos") {
        "Option"
    } else {
        "Alt"
    };
    format!("Ctrl+Shift+{alt}+{key}")
}

/// The stream menu, the help list and the metrics, top to bottom, when any is shown. With the
/// metrics goes the reason input does not reach the host (`input`), so "nothing reacts" can be
/// told from a dead stream.
pub(super) fn panel_text(
    menu: Option<&str>,
    help: bool,
    metrics: Option<&str>,
    input: Option<&str>,
) -> Option<String> {
    let metrics = metrics.map(|metrics| match input {
        Some(note) => format!("{metrics}\n{}", crate::tr(note)),
        None => metrics.to_owned(),
    });
    let help = help.then(shortcut_help);
    let parts: Vec<String> = [menu.map(str::to_owned), help, metrics]
        .into_iter()
        .flatten()
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

/// The stream shortcuts, for the help panel (Ctrl+Shift+Alt+H).
pub(super) fn shortcut_help() -> String {
    let mut lines = vec![crate::tr("Сочетания во время трансляции")];
    for (key, action) in [
        ('Q', "отключиться"),
        ('E', "отключиться и закрыть Rustylight"),
        ('Z', "отпустить мышь и клавиатуру"),
        ('X', "полный экран"),
        ('D', "свернуть окно"),
        ('S', "метрики потока"),
        ('M', "режим мыши: для игр или рабочего стола"),
        ('C', "показать или скрыть курсор"),
        ('L', "удерживать указатель в окне"),
        ('K', "захват системных сочетаний"),
        ('V', "вставить текст из буфера обмена"),
        ('B', "передача файлов"),
        ('N', "следующий экран хоста"),
        ('U', "микрофон"),
        (
            'O',
            "меню трансляции (на геймпаде — Select и Start на секунду)",
        ),
        ('H', "этот список"),
    ] {
        lines.push(format!("{} — {}", chord(key), crate::tr(action)));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::panel_text;

    #[test]
    fn the_menu_comes_first_then_help_then_metrics() {
        assert_eq!(panel_text(None, false, None, None), None);
        assert_eq!(
            panel_text(Some("menu"), false, Some("metrics"), Some("note")).as_deref(),
            Some("menu\n\nmetrics\nnote")
        );
        let all = panel_text(Some("menu"), true, Some("metrics"), None).unwrap();
        assert!(all.starts_with("menu\n\n"));
        assert!(all.ends_with("\n\nmetrics"));
        assert!(all.contains("этот список"));
    }
}
