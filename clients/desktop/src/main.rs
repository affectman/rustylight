#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod cli;
mod config;
mod extras;
mod input;
mod launcher;
#[cfg(test)]
mod locale_coverage;
mod log_file;
mod media;
mod player;

/// A message in the language the launcher uses (`locale::current`), for text that goes straight
/// to the system: window titles, dialogs, notices over the stream.
pub(crate) fn tr(text: &str) -> String {
    rustylight_launcher::locale::current().message(text)
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg != "--viewer") {
        attach_console();
    }
    if args.is_empty() {
        // The launcher has no console of its own: its log is a file, and a panic that
        // ends it says where that file is.
        log_file::report_panics(log_file::init_launcher());
    } else {
        // The viewer's output goes to the file the launcher opened for it, a command's
        // to its terminal.
        env_logger::Builder::from_env(
            env_logger::Env::default().default_filter_or("rustylight_launcher=warn"),
        )
        .init();
    }
    if let Err(e) = run(&args) {
        let message =
            rustylight_launcher::locale::current().message(&rustylight_app::user_error(&e));
        eprintln!("{message}");
        if args.first().is_some_and(|arg| arg == "--viewer")
            && let Some(path) = std::env::var_os(player::RESULT_ENV)
            && let Err(error) = std::fs::write(&path, &message)
        {
            eprintln!("Viewer result not written: {error}");
        }
        if args.is_empty() {
            let _ = sdl2::messagebox::show_simple_message_box(
                sdl2::messagebox::MessageBoxFlag::ERROR,
                "Rustylight",
                &message,
                None,
            );
        }
        std::process::exit(1);
    }
}
fn attach_console() {
    #[cfg(all(windows, not(debug_assertions)))]
    {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        // SAFETY: AttachConsole takes a fixed sentinel and does not retain caller memory.
        // Redirected standard streams work without a parent console.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}

fn run(args: &[String]) -> anyhow::Result<()> {
    if args == ["--version"] {
        println!("Rustylight {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.first().is_some_and(|a| a == "--viewer") {
        // The sixth argument (playback settings and language) comes from launchers of this
        // version; older launchers and test harnesses pass five and the viewer reads the file.
        anyhow::ensure!(
            matches!(args.len(), 5 | 6),
            "Некорректные параметры запуска"
        );
        let profile = serde_json::from_str(&args[4])?;
        let start = player::Start::parse(&args[3])?;
        let viewer = args
            .get(5)
            .map(|json| serde_json::from_str(json))
            .transpose()?;
        if player::run(&args[1], args[2].parse()?, start, profile, viewer)? {
            std::process::exit(player::EXIT_LAUNCHER);
        }
        return Ok(());
    }
    if !args.is_empty() {
        return cli::run(args);
    }
    // The decoder probe runs while the profile lock, settings and controllers are set up.
    media::video::prefetch_caps();
    let _profile_guard = config::store::launcher_lock()?;
    let first_start = config::settings::Settings::is_first_start();
    let settings = config::settings::Settings::load().unwrap_or_default();
    rustylight_launcher::locale::set_current(settings.prefs.language);
    let controller = match launcher::navigation::LauncherNavigation::open() {
        Ok(navigation) => Some(Box::new(navigation) as Box<dyn rustylight_launcher::Controller>),
        Err(error) => {
            eprintln!("Launcher controller input unavailable: {error}");
            None
        }
    };
    let caps = media::video::caps();
    let hardware_hevc = caps.hevc();
    let front = launcher::front::DesktopFront::new(&settings, caps).starting_fresh(first_start);
    rustylight_launcher::run(rustylight_launcher::Config {
        host: Box::new(launcher::host::DesktopHost { hardware_hevc }),
        front: Box::new(front),
        controller,
        discover: std::sync::Arc::new(|| {
            rustylight_app::discover_hosts(std::time::Duration::from_secs(4))
        }),
    })
}
