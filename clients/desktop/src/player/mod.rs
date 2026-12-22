//! The stream window: one session from the start on the host to the last frame.
//!
//! A session has three phases. [`shell`] opens the window and waits for the host to start the
//! app (connecting); [`session`] streams; [`recovery`] resumes a lost connection. The window's
//! events are read in one place, [`events`], whatever the phase.
pub mod connection;
mod decoder;
pub mod diagnostics;
pub mod display;
mod events;
mod host_events;
mod menu;
pub mod overlay;
mod panel;
mod recovery;
mod report;
mod session;
mod shell;
mod stage;
mod test_hooks;
mod wifi;

use crate::config::{
    settings::{CodecPreference, Local, Playback, Settings, recommended_bitrate},
    store,
};
use anyhow::{Result, anyhow, ensure};
use report::Reporting;
use rustylight_app::{Begin, Client, Profile, StreamOptions};
use session::Session;
use shell::{Connected, Shell};

fn sdl<T>(r: Result<T, String>) -> Result<T> {
    r.map_err(|e| anyhow!(e))
}
pub const EXIT_LAUNCHER: i32 = 77;
/// The file where the viewer leaves the message of a failed session for the launcher. Without it
/// the launcher would have to guess the message from everything the viewer printed.
pub const RESULT_ENV: &str = "RUSTYLIGHT_VIEWER_RESULT";

/// How the viewer opens the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    Launch,
    Resume,
    /// Close the running app (`expected`) and launch this one.
    Switch(i32),
    /// Continue the game another paired device runs on a Rustyshine host.
    TakeOver,
}

impl Start {
    pub fn parse(mode: &str) -> Result<Self> {
        Ok(match mode {
            "launch" => Self::Launch,
            "resume" => Self::Resume,
            "takeover" => Self::TakeOver,
            mode => Self::Switch(
                mode.strip_prefix("switch:")
                    .ok_or_else(|| anyhow!("Неизвестный режим запуска"))?
                    .parse()?,
            ),
        })
    }
}

/// What the launcher resolved for this stream, passed to the `--viewer` process.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct ViewerSettings {
    pub playback: Playback,
    pub language: rustylight_launcher::locale::Language,
}

pub fn run(
    address: &str,
    app: i32,
    start: Start,
    profile: Profile,
    viewer: Option<ViewerSettings>,
) -> Result<bool> {
    let mut playback = match viewer {
        Some(viewer) => {
            rustylight_launcher::locale::set_current(viewer.language);
            viewer.playback
        }
        None => {
            let settings = Settings::load()?;
            rustylight_launcher::locale::set_current(settings.prefs.language);
            settings.playback
        }
    };
    playback.sanitize();
    run_with_playback(address, app, start, profile, None, playback)
}

pub fn run_with_playback(
    address: &str,
    app: i32,
    start: Start,
    mut profile: Profile,
    codec: Option<CodecPreference>,
    settings: Playback,
) -> Result<bool> {
    settings.validate()?;
    if settings.auto_bitrate {
        profile.bitrate_kbps = recommended_bitrate(profile);
    }
    // The decoder probe overlaps loading the profile and asking the host.
    crate::media::video::prefetch_caps();
    let mut client = store::load()?;
    let info = client.inspect(address)?;
    let local = Local::new(
        crate::media::video::caps(),
        settings.decoder,
        (profile.width, profile.height),
    );
    ensure!(
        info.paired,
        "Сопряжение отозвано. Откройте компьютер и создайте новое."
    );
    let preference = codec.unwrap_or(settings.codec);
    let requested = settings.stream_options();
    let resolved = preference.for_host(profile.hevc, info.codec_modes, local, requested);
    // The report keeps what the user asked for; the samples show what was used.
    // RUSTYLIGHT_RECORD_METRICS turns the session report on without touching the profile, for
    // the lab and benchmarks.
    let record = client.record_metrics() || std::env::var_os("RUSTYLIGHT_RECORD_METRICS").is_some();
    let mut report = Reporting::new(record, profile, requested, Some(&info.id));
    if let Some(notice) = resolved.notice {
        report.video_notice = Some(notice.to_owned());
    }
    let options = resolved.options;
    let mut end_app = settings.auto_quit;
    let mut sleep = false;
    let mut result = play(
        &mut client,
        app,
        start,
        SessionConfig {
            profile,
            settings,
            options,
            preference,
            host_modes: info.codec_modes,
            offers_sleep: info.offers_sleep(),
        },
        &mut report,
    )
    .map(|ending| {
        end_app |= ending.end_app;
        sleep = ending.sleep;
        ending.exit_launcher
    });
    client.disconnect();
    if result.is_ok() && sleep {
        result = result.and_then(|exit| {
            client.sleep_host()?;
            store::save(&client)?;
            Ok(exit)
        });
    } else if result.is_ok() && end_app {
        result = result.and_then(|exit| {
            // The app may have closed itself, or never started: that is the wanted outcome.
            client.end_session_app(app)?;
            store::save(&client)?;
            Ok(exit)
        });
    }
    // A report that could not be finished (disk full, folder removed) is not the session's
    // outcome: the user keeps the real error, or a clean exit and "leave the launcher".
    if let Err(log_error) = report.finish(result.is_ok()) {
        eprintln!("Metrics report not finished: {log_error:#}");
    }
    result
}

struct SessionConfig {
    profile: Profile,
    settings: Playback,
    options: StreamOptions,
    preference: CodecPreference,
    host_modes: u32,
    offers_sleep: bool,
}

/// One session in three phases: the shell waits for the host to start the app, then the session
/// streams, recovering the connection when it is lost. Returns whether the launcher closes too
/// and whether the game ends on the host.
fn play(
    client: &mut Client,
    app: i32,
    start: Start,
    config: SessionConfig,
    report: &mut Reporting,
) -> Result<session::Ending> {
    let (mut shell, output) = Shell::open(config, report)?;
    let begin = match start {
        Start::Switch(expected) => Begin::Switch(expected),
        Start::TakeOver => Begin::TakeOver,
        Start::Resume => Begin::Resume,
        Start::Launch => Begin::Launch,
    };
    if let Connected::Abandoned { exit_launcher } = shell.connect(client, begin, app)? {
        return Ok(session::Ending {
            exit_launcher,
            ..Default::default()
        });
    }
    Session::start(shell, output, client, app, report)?.run(client)
}
