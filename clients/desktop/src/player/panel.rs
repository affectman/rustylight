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

/// The help list above the metrics, when either is shown. With the metrics goes the reason
/// input does not reach the host (`input`), so "nothing reacts" can be told from a dead stream.
pub(super) fn panel_text(help: bool, metrics: Option<&str>, input: Option<&str>) -> Option<String> {
    let metrics = metrics.map(|metrics| match input {
        Some(note) => format!("{metrics}\n{}", crate::tr(note)),
        None => metrics.to_owned(),
    });
    match (help, metrics) {
        (true, Some(metrics)) => Some(format!("{}\n\n{metrics}", shortcut_help())),
        (true, None) => Some(shortcut_help()),
        (false, metrics) => metrics,
    }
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
        ('H', "этот список"),
    ] {
        lines.push(format!("{} — {}", chord(key), crate::tr(action)));
    }
    lines.join("\n")
}
