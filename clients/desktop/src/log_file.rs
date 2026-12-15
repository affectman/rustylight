//! The launcher's log file, and what a panic leaves behind.
//!
//! The release build has no console (`windows_subsystem = "windows"`), and a launcher
//! opened from a dock or the Start menu has none either: what it logged went nowhere,
//! and a panic closed the window without a word. The launcher writes
//! `logs/launcher.log` next to the viewer's log and keeps the one before it.
use std::{
    fs::File,
    io::Write,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

/// What the file takes unless `RUST_LOG` says otherwise: the client's own messages, and
/// the warnings of everything else.
const FILTER: &str = "warn,rustylight=info,rustylight_launcher=info,rustylight_app=info,rustylight_host=info,rustylight_stream=info";

/// `logs/<name>-last.log`, opened empty. The one before it stays as
/// `<name>-previous.log`, so a run that went well does not erase the one a user wants to
/// report.
pub fn open(name: &str) -> Option<(PathBuf, File)> {
    let directory = crate::player::diagnostics::directory().ok()?;
    let path = directory.join(format!("{name}-last.log"));
    let opened = std::fs::create_dir_all(&directory).and_then(|()| {
        if path.exists() {
            std::fs::rename(&path, directory.join(format!("{name}-previous.log")))?;
        }
        File::create(&path)
    });
    match opened {
        Ok(file) => Some((path, file)),
        Err(error) => {
            eprintln!("Log {name} not opened: {error}");
            None
        }
    }
}

/// Send the launcher's log to its file, or to the console when the file cannot be
/// opened. Returns the file.
pub fn init_launcher() -> Option<PathBuf> {
    let mut builder =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(FILTER));
    let opened = open("launcher").and_then(|(path, file)| Some((path, file.try_clone().ok()?)));
    let path = opened.map(|(path, file)| {
        builder
            .target(env_logger::Target::Pipe(Box::new(file)))
            .format(|buffer, record| {
                writeln!(
                    buffer,
                    "{} {:<5} {}: {}",
                    utc(SystemTime::now()),
                    record.level(),
                    record.target(),
                    record.args()
                )
            });
        path
    });
    builder.init();
    log::info!("Rustylight {}", env!("CARGO_PKG_VERSION"));
    path
}

/// A panic becomes a line of the log. When it ends the launcher itself, the owner is
/// told where that log is; a panic of a worker thread leaves the window open, and the
/// launcher says on its own that its worker is gone.
pub fn report_panics(log: Option<PathBuf>) {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        log::error!("{}", panic_line(thread.name(), &info.to_string()));
        log::logger().flush();
        default(info);
        if thread.name() == Some("main") {
            let ended = "Rustylight неожиданно завершился.";
            let message = match &log {
                Some(path) => format!("{ended} Журнал: {}", path.display()),
                None => ended.to_owned(),
            };
            let _ = sdl2::messagebox::show_simple_message_box(
                sdl2::messagebox::MessageBoxFlag::ERROR,
                "Rustylight",
                &crate::tr(&message),
                None,
            );
        }
    }));
}

/// One line for the log: Rust prints the place and the message on lines of their own.
fn panic_line(thread: Option<&str>, info: &str) -> String {
    let words: Vec<_> = info.split_whitespace().collect();
    format!(
        "Thread {} {}",
        thread.unwrap_or("without a name"),
        words.join(" ")
    )
}

/// `2026-12-13T09:41:07Z`: the time of a log line, in UTC so that a log from another
/// time zone reads the same.
fn utc(now: SystemTime) -> String {
    let seconds = now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Days since 1970 to a date of the Gregorian calendar (H. Hinnant's civil_from_days),
    // with the year starting in March so that the leap day comes last.
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_log_line_carries_the_utc_time() {
        let at = |seconds| utc(UNIX_EPOCH + Duration::from_secs(seconds));
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        // The last second of a leap day and the first of the day after it.
        assert_eq!(at(951_868_799), "2000-02-29T23:59:59Z");
        assert_eq!(at(951_868_800), "2000-03-01T00:00:00Z");
        assert_eq!(at(1_797_154_867), "2026-12-13T09:41:07Z");
        // A year that is not a leap year although it divides by four.
        assert_eq!(at(4_107_542_400), "2100-03-01T00:00:00Z");
    }

    #[test]
    fn a_panic_is_one_line() {
        assert_eq!(
            panic_line(Some("main"), "panicked at src/a.rs:3:5:\nno window"),
            "Thread main panicked at src/a.rs:3:5: no window"
        );
        assert!(panic_line(None, "panicked").starts_with("Thread without a name "));
    }
}
