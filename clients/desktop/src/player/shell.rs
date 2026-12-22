//! What a session has before there is a stream: the window, the decoder, input and the audio
//! device. The shell waits for the host to start the app and then becomes a [`Session`].
//!
//! [`Session`]: super::session::Session
use super::{
    SessionConfig,
    decoder::{DecoderSlot, open_first},
    events::{Decision, Phase, decide},
    menu::{Chord, Menu, Stick},
    recovery::Cancel,
    report::Reporting,
    sdl,
    stage::Stage,
    test_hooks::Hooks,
};
use crate::{
    config::{settings::Playback, store},
    extras::Extras,
    input::{controls::Controls, gamepad::Pads},
    media::sound::Output,
};
use anyhow::{Result, anyhow};
use rustylight_app::{Begin, Client, Profile, StreamOptions};
use sdl2::{AudioSubsystem, EventPump, EventSubsystem, event::Event};
use std::{fs::File, io::BufWriter, path::PathBuf, time::Duration};

/// How the wait for the host ended.
pub(super) enum Connected {
    Live,
    /// The user closed the window before the stream started: not an error to report.
    Abandoned {
        exit_launcher: bool,
    },
}

/// Fields are dropped top to bottom, in the order the session always closed them: input and the
/// event pump first, the decoder before the window it draws on, SDL last.
pub(super) struct Shell {
    pub(super) extras: Extras,
    pub(super) controls: Controls,
    pub(super) events: EventPump,
    /// An event the last wait took from SDL's queue, handled first in the next pass.
    pub(super) waited: Option<Event>,
    /// Lets the stream's threads wake the session loop out of its wait.
    pub(super) wakeup: Wakeup,
    pub(super) pads: Pads,
    /// The stream menu, and the controller chord and stick that drive it.
    pub(super) menu: Menu,
    pub(super) chord: Chord,
    pub(super) stick: Stick,
    pub(super) audio: AudioSubsystem,
    pub(super) decoder: DecoderSlot,
    pub(super) stage: Stage,
    pub(super) profile: Profile,
    /// The playback settings as this session uses them: without a display mode for the stream,
    /// fullscreen is borderless.
    pub(super) settings: Playback,
    /// What is streamed: the request, less what the decoder could not open.
    pub(super) options: StreamOptions,
    /// The host puts its computer to sleep when this client asks: an entry of the menu.
    pub(super) offers_sleep: bool,
    /// Tests and benchmarks: the session ends by itself after this long.
    pub(super) run_limit: Option<Duration>,
    /// The text file of the benchmark tooling (`RUSTYLIGHT_STATS`).
    pub(super) stats: Option<BufWriter<File>>,
    /// Tests only: a scripted user and the recorded video.
    pub(super) hooks: Hooks,
}

impl Shell {
    /// Opens the window and everything the stream will need, so a missing decoder or audio
    /// device is known before the host is asked to start anything. The audio output comes
    /// separately: the sound takes it once the host has named the channel layout.
    pub(super) fn open(config: SessionConfig, report: &mut Reporting) -> Result<(Self, Output)> {
        let SessionConfig {
            profile,
            mut settings,
            mut options,
            preference,
            host_modes,
            offers_sleep,
        } = config;
        // Keep the explicit benchmark output compatible with existing tooling.
        let stats = std::env::var_os("RUSTYLIGHT_STATS")
            .map(|path| -> Result<_> {
                let path = PathBuf::from(path);
                if let Some(parent) = path
                    .parent()
                    .filter(|parent| !parent.as_os_str().is_empty())
                {
                    std::fs::create_dir_all(parent)?;
                }
                Ok(BufWriter::new(File::create(path)?))
            })
            .transpose()?;
        let run_limit = std::env::var("RUSTYLIGHT_STREAM_SECONDS")
            .ok()
            .map(|n| n.parse::<u32>())
            .transpose()?
            .map(|n| Duration::from_secs(u64::from(n)));
        let hidden = std::env::var_os("RUSTYLIGHT_TEST_HIDDEN").is_some() && run_limit.is_some();
        let hooks = Hooks::from_env(run_limit.is_some())?;
        let (mut stage, display_notice) = Stage::open(profile, &mut settings, hidden)?;
        if let Some(notice) = display_notice {
            report.video_notice.get_or_insert_with(|| notice.into());
        }
        let (decoder, decoder_notice) = open_first(
            &stage.window,
            profile,
            &mut options,
            settings,
            preference,
            host_modes,
        )?;
        if decoder_notice.is_some() {
            report.video_notice = decoder_notice;
        }
        report.codec = Some(options.video_codec(profile.hevc));
        report.latest.video_codec = report.codec;
        let audio = sdl(stage.sdl.audio())?;
        // Without a sound device (no speakers, a virtual machine) the picture and the input
        // still work; the notice says why it is silent.
        let output = Output::open(&audio, settings.audio_channels).unwrap_or_else(|error| {
            eprintln!("No audio output, streaming without sound: {error:#}");
            report.audio_notice = Some("Нет устройства вывода звука: поток идёт без звука.".into());
            Output::silent(settings.audio_channels)
        });
        let pads = Pads::new(sdl(stage.sdl.game_controller())?, settings.pads())?;
        let events = sdl(stage.sdl.event_pump())?;
        let wakeup = Wakeup::new(sdl(stage.sdl.event())?)?;
        let mut controls = Controls::new(settings, profile);
        if hooks.script.is_some() {
            controls.pin_focus();
        }
        controls.sync(&mut stage.window)?;
        Ok((
            Self {
                extras: Extras::default(),
                controls,
                events,
                waited: None,
                wakeup,
                pads,
                menu: Menu::default(),
                chord: Chord::default(),
                stick: Stick::default(),
                audio,
                decoder: DecoderSlot::new(decoder),
                stage,
                profile,
                settings,
                options,
                offers_sleep,
                run_limit,
                stats,
                hooks,
            },
            output,
        ))
    }

    /// The connecting phase. The host may take seconds to start the app: the window keeps
    /// answering meanwhile, and closing it abandons the start instead of waiting for the host.
    /// Nothing goes to the host yet, but the events still count: the window gains its focus
    /// here (on a Mac only while events are pumped), and the shortcuts that leave or resize the
    /// window work.
    pub(super) fn connect(
        &mut self,
        client: &mut Client,
        begin: Begin,
        app: i32,
    ) -> Result<Connected> {
        let cancel = Cancel::default();
        let start = client.prepare_begin(begin, app, self.profile, self.options, cancel.live())?;
        let attempt = std::thread::Builder::new()
            .name("stream-start".into())
            .spawn(start)?;
        let mut exit_launcher = false;
        while !attempt.is_finished() {
            let mut focus = self.focus_event();
            while let Some(event) = self.next_event(&mut focus) {
                match self.dispatch(event, None) {
                    Ok(action) => {
                        if let Decision::Leave {
                            exit_launcher: exit,
                        } = decide(Phase::Connecting, action)
                        {
                            exit_launcher |= exit;
                            cancel.set();
                        }
                    }
                    Err(error) => eprintln!("{error:#}"),
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let outcome = match attempt.join() {
            Ok((started, outcome)) => {
                *client = started;
                outcome
            }
            Err(_) => Err(anyhow!("Сбой запуска сеанса")),
        };
        // The stream does not depend on the stored copy: a profile that cannot be written now
        // (a refused keychain, a full disk) is no reason to end a session that has started.
        if let Err(error) = store::save(client) {
            eprintln!("Profile not saved after the start: {error:#}");
        }
        match outcome {
            // The window was closed while the host started the app: the stream that came up
            // anyway is closed by the caller, as after a disconnect.
            _ if cancel.is_set() => Ok(Connected::Abandoned { exit_launcher }),
            Ok(()) => Ok(Connected::Live),
            Err(error) => Err(error),
        }
    }
}

/// An SDL user event the stream's threads push when the host sent something, so the session
/// loop can sleep in SDL's wait instead of polling the stream every couple of milliseconds.
pub(super) struct Wakeup {
    events: EventSubsystem,
    kind: u32,
}

impl Wakeup {
    fn new(events: EventSubsystem) -> Result<Self> {
        // SAFETY: Registering a user event type has no preconditions; SDL hands out a fresh id.
        let kind = sdl(unsafe { events.register_event() })?;
        Ok(Self { events, kind })
    }

    /// Wakes the loop on every event of `client`'s stream. A stream takes one waker, so this
    /// runs for each new stream: the first and every resumed one.
    pub(super) fn attach(&self, client: &Client) {
        let Some(stream) = client.stream() else {
            return;
        };
        let sender = self.events.event_sender();
        let kind = self.kind;
        let attached = stream.set_event_waker(move || {
            // A full queue already wakes the loop; nothing is lost when this push fails.
            let _ = sender.push_event(Event::User {
                timestamp: 0,
                window_id: 0,
                type_: kind,
                code: 0,
                data1: std::ptr::null_mut(),
                data2: std::ptr::null_mut(),
            });
        });
        if let Err(error) = attached {
            eprintln!("The session loop polls the stream: {error:#}");
        }
    }
}
