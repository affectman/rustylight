//! The app's log: a file in the data folder (the previous run's is kept as `.1`) and stderr,
//! which Developer Mode shows in the TV's own log.
use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

struct FileLog {
    file: Option<Mutex<File>>,
}

impl log::Log for FileLog {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
            || (metadata.level() <= log::Level::Debug
                && metadata.target().starts_with("rustylight"))
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0., |elapsed| elapsed.as_secs_f64());
        let line = format!(
            "{stamp:.3} {} {}: {}\n",
            record.level(),
            record.target(),
            record.args()
        );
        eprint!("{line}");
        if let Some(file) = &self.file
            && let Ok(mut file) = file.lock()
        {
            let _ = file.write_all(line.as_bytes());
        }
    }

    fn flush(&self) {
        if let Some(file) = &self.file
            && let Ok(mut file) = file.lock()
        {
            let _ = file.flush();
        }
    }
}

pub fn install(path: &Path) {
    let _ = std::fs::rename(path, path.with_extension("log.1"));
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .ok()
        .map(Mutex::new);
    if log::set_boxed_logger(Box::new(FileLog { file })).is_ok() {
        log::set_max_level(log::LevelFilter::Debug);
    }
}
