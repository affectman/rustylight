//! A session once its stream is up: the streaming phase, and the bookkeeping the recovering
//! phase shares with it.
use super::{
    connection::ConnectionWatch,
    decoder::{SinkGuard, attach_sinks, decoder_for_audio, reopen_decoder},
    diagnostics::{Sampler, Totals},
    events::{Decision, Phase, decide},
    host_events::Drained,
    menu::Context as MenuContext,
    overlay::Overlay,
    panel::panel_text,
    report::{Counters, Reporting, presentation_count, write_stats},
    shell::Shell,
    test_hooks::{Action, PointerMode},
};
use crate::{
    config::settings::Pointer,
    input::controls::LocalAction,
    media::{
        sound::{Output, Sound},
        video::{DecodeStats, Health, Reopens},
    },
};
use anyhow::Result;
use rustylight_app::{Client, ControlClosed, HdrMetadata, Input};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// The longest a streaming pass waits for an event: what runs on a clock (the metrics panel,
/// notices, the decoder's health) still gets 60 passes a second.
const IDLE_PASS: Duration = Duration::from_millis(16);
/// The wait while the left stick moves the mouse or the microphone sends: their 12 ms and 20 ms
/// cadences need shorter passes.
const BUSY_PASS: Duration = Duration::from_millis(4);

/// Whether a failure to send input means the connection is gone. The stream also refuses input
/// it cannot send (text with a NUL, touch a host does not take): that input is dropped, and the
/// session goes on instead of reconnecting.
fn connection_lost(error: &anyhow::Error, client: &Client) -> bool {
    client.stream().is_none() || error.downcast_ref::<ControlClosed>().is_some()
}

/// How a pass of the session loop ended.
pub(super) enum Step {
    Continue,
    /// The connection was lost for this reason: recover.
    Lost(String),
    /// The recovery brought the stream back.
    Resumed,
    Leave {
        exit_launcher: bool,
    },
}

/// What the panel over the stream shows.
pub(super) struct Panel {
    show_metrics: bool,
    show_help: bool,
    pub(super) metrics_text: Option<String>,
    recording_warning_shown: bool,
}

/// Fields are dropped top to bottom. The sinks go before the sound: the stream lets go of the
/// audio device before it closes, and both before the shell, whose audio subsystem goes after
/// them and whose window goes after the decoder.
pub(super) struct Session<'a> {
    pub(super) overlay: Overlay,
    /// Wi-Fi without background scans for as long as the session lasts, recovery included.
    _wifi: super::wifi::WifiStreaming,
    pub(super) sinks: SinkGuard,
    pub(super) sound: Arc<Sound>,
    pub(super) shell: Shell,
    pub(super) report: &'a mut Reporting,
    pub(super) app: i32,
    pub(super) panel: Panel,
    pub(super) counters: Counters,
    pub(super) sampler: Sampler,
    pub(super) connection: ConnectionWatch,
    reopens: Reopens,
    /// Re-applied when the decoder is opened again in the middle of a session.
    pub(super) hdr_metadata: Option<HdrMetadata>,
    /// Tests only: the loop stops once for this long, three seconds in, as it does in the modal
    /// loop of a window being dragged. The decoding thread must keep showing frames.
    test_stall: Option<Duration>,
    /// The host closed the stream itself; its control channel is gone, so nothing is released.
    pub(super) ended_by_host: bool,
    /// The user ended the game from the menu: the host closes it once the stream is gone.
    end_app: bool,
    /// The user put the computer to sleep from the menu: asked once the stream is gone.
    sleep: bool,
}

/// How the session ended, for the launcher.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Ending {
    pub(super) exit_launcher: bool,
    /// End the game on the host, whatever the launcher's setting.
    pub(super) end_app: bool,
    /// Put the host computer to sleep, which ends the session as well.
    pub(super) sleep: bool,
}

impl<'a> Session<'a> {
    /// The stream has started: sound and sinks for it, and what happened while the host was
    /// starting the app — the window's focus as SDL has it now (with the grab it implies) and
    /// controllers that were plugged in or removed.
    pub(super) fn start(
        mut shell: Shell,
        output: Output,
        client: &Client,
        app: i32,
        report: &'a mut Reporting,
    ) -> Result<Self> {
        shell.controls.sync(&mut shell.stage.window)?;
        shell.pads.rescan()?;
        let sound = Arc::new(Sound::new(
            output,
            decoder_for_audio(client, shell.settings.audio_channels)?,
        ));
        // Taken away from the session loop: the stream's receiving threads feed the decoder and
        // the sound from now on.
        shell.wakeup.attach(client);
        let sinks = SinkGuard(attach_sinks(
            client,
            &shell.decoder,
            &sound,
            shell.hooks.recorder.as_ref(),
        ));
        shell.pads.announce_all(client)?;
        sound.output().resume();
        let hidden = shell.stage.hidden;
        // A mode that had to change is a short notice; the metrics panel stays the user's choice.
        for notice in [&report.video_notice, &report.audio_notice]
            .into_iter()
            .flatten()
        {
            shell.extras.notify(notice.clone());
        }
        let show_metrics = shell.settings.show_metrics
            || (hidden && std::env::var_os("RUSTYLIGHT_TEST_SHOW_METRICS").is_some());
        let metrics_text = show_metrics.then(|| report.overlay_text(shell.profile));
        let counters = Counters::new(report.origin);
        report.event("stream_started");
        #[cfg(any(windows, target_os = "macos"))]
        shell
            .extras
            .local_clipboard(client, &shell.stage.video, shell.controls.is_focused());
        let test_stall = hidden
            .then(|| std::env::var("RUSTYLIGHT_TEST_STALL_MS").ok())
            .flatten()
            .and_then(|ms| ms.parse().ok())
            .map(Duration::from_millis);
        Ok(Self {
            overlay: Overlay::default(),
            _wifi: super::wifi::WifiStreaming::start(),
            sinks,
            sound,
            shell,
            report,
            app,
            panel: Panel {
                show_metrics,
                show_help: false,
                metrics_text,
                recording_warning_shown: false,
            },
            counters,
            sampler: Sampler::new(),
            connection: ConnectionWatch::default(),
            reopens: Reopens::default(),
            hdr_metadata: None,
            test_stall,
            ended_by_host: false,
            end_app: false,
            sleep: false,
        })
    }

    /// The streaming and recovering phases, until the user or the host ends the session.
    pub(super) fn run(mut self, client: &mut Client) -> Result<Ending> {
        let mut recovery = None;
        let exit_launcher = loop {
            let step = match &mut recovery {
                None => self.stream_pass(client)?,
                Some(recovery) => self.recovery_pass(client, recovery)?,
            };
            match step {
                Step::Continue => {}
                Step::Lost(reason) => recovery = Some(self.enter_recovery(client, reason)),
                Step::Resumed => recovery = None,
                Step::Leave { exit_launcher } => break exit_launcher,
            }
        };
        // An attempt still running is told to stop before the last sample is taken.
        let recovering = recovery.take().is_some();
        let (end_app, sleep) = (self.end_app, self.sleep);
        self.finish(client, recovering)?;
        Ok(Ending {
            exit_launcher,
            end_app,
            sleep,
        })
    }

    /// One pass of the streaming phase: the decoder's health, the window's events, then
    /// everything the host sent since the last pass.
    fn stream_pass(&mut self, client: &mut Client) -> Result<Step> {
        if let Some(stall) = self
            .test_stall
            .take_if(|_| self.counters.playback_start.elapsed() >= Duration::from_secs(3))
        {
            std::thread::sleep(stall);
        }
        self.count_received();
        self.sound
            .set_muted(self.shell.settings.mute_unfocused && !self.shell.controls.is_focused());
        self.check_decoder(client)?;
        if self.report.failure.is_some() && !self.panel.recording_warning_shown {
            self.panel.show_metrics = true;
            self.refresh_metrics();
            self.panel.recording_warning_shown = true;
        }
        if self.limit_reached() {
            return Ok(Step::Leave {
                exit_launcher: false,
            });
        }
        let mut input_failure = None;
        let mut focus = self.shell.focus_event();
        while let Some(event) = self.shell.next_event(&mut focus) {
            match self.shell.dispatch(event, Some(&*client)) {
                Ok(action) => {
                    if let Some(exit_launcher) =
                        self.apply(decide(Phase::Streaming, action), client)
                    {
                        return Ok(Step::Leave { exit_launcher });
                    }
                }
                Err(error) if connection_lost(&error, client) => {
                    input_failure = Some(error);
                    break;
                }
                Err(error) => eprintln!("Input not sent: {error:#}"),
            }
        }
        if input_failure.is_none() {
            match self.scripted_input(client) {
                Ok(Some(leave)) => return Ok(leave),
                Ok(None) => {}
                Err(error) if connection_lost(&error, client) => input_failure = Some(error),
                Err(error) => eprintln!("Scripted input not sent: {error:#}"),
            }
        }
        if input_failure.is_none()
            && let Err(error) = self.shell.menu_chord(client)
        {
            input_failure = Some(error);
        }
        let shell = &mut self.shell;
        if input_failure.is_none()
            && !shell.menu.is_open()
            && (shell.controls.is_focused() || shell.settings.gamepad_unfocused)
            && let Err(error) = shell.pads.tick_mouse(client)
        {
            input_failure = Some(error);
        }
        if input_failure.is_none()
            && let Err(error) = shell.pads.tick_battery(client)
        {
            input_failure = Some(error);
        }
        if input_failure.is_none()
            && let Err(error) = shell.controls.sync_pointer(client, &shell.stage.window)
        {
            input_failure = Some(error);
        }
        shell.extras.pump(client)?;
        #[cfg(any(windows, target_os = "macos"))]
        shell.extras.poll_dialogs(&shell.stage.window);
        let menu = shell.menu.is_open().then(|| {
            let context = MenuContext {
                metrics: self.panel.show_metrics,
                fullscreen: shell.fullscreen(),
                displays: shell.extras.menu_displays(client),
                microphone: shell.extras.microphone_offered(client),
                files: shell.extras.files_offered(client),
                end_on_leave: shell.settings.auto_quit,
                sleep: shell.offers_sleep,
            };
            shell.menu.render(&context)
        });
        let panel = panel_text(
            menu.as_deref(),
            self.panel.show_help,
            self.panel.metrics_text.as_deref(),
            shell.controls.input_note(),
        );
        self.overlay.update(
            &shell.stage.window,
            &shell.decoder,
            shell.extras.notice(),
            panel.as_deref(),
        );
        match self.drain_packets(client, input_failure)? {
            Drained::Idle => {}
            Drained::Lost(reason) => return Ok(Step::Lost(reason)),
            Drained::Ended => {
                return Ok(Step::Leave {
                    exit_launcher: false,
                });
            }
        }
        if self.counters.last_stats.elapsed() >= Duration::from_secs(1) {
            self.second(client)?;
        }
        // Input wakes the wait at once, and so does anything the host sends (the stream's
        // wakeup); the timeout only paces the work that runs on a clock.
        let timeout = if self.shell.pads.needs_ticks() || self.shell.extras.microphone_on() {
            BUSY_PASS
        } else {
            IDLE_PASS
        };
        self.shell.wait(timeout);
        Ok(Step::Continue)
    }

    /// Tests only: the steps of the scripted user that are due, through the same dispatch as
    /// SDL's events. `Some` ends the session.
    fn scripted_input(&mut self, client: &Client) -> Result<Option<Step>> {
        let shell = &mut self.shell;
        let Some(script) = &mut shell.hooks.script else {
            return Ok(None);
        };
        let actions = script.due(
            Instant::now(),
            self.counters.received,
            &shell.stage.window,
            &shell.profile,
        );
        for action in actions {
            match action {
                Action::Event(event) => {
                    let action = self.shell.dispatch(event, Some(client))?;
                    if let Some(exit_launcher) =
                        self.apply(decide(Phase::Streaming, action), client)
                    {
                        return Ok(Some(Step::Leave { exit_launcher }));
                    }
                }
                Action::Pointer(mode) => self.shell.controls.set_pointer(match mode {
                    PointerMode::Desktop => Pointer::Desktop,
                    PointerMode::Game => Pointer::Game,
                }),
                Action::End => {
                    return Ok(Some(Step::Leave {
                        exit_launcher: false,
                    }));
                }
            }
        }
        Ok(None)
    }

    /// Carries out what a local action means in the current phase. `Some` ends the session and
    /// says whether the launcher closes with it.
    pub(super) fn apply(&mut self, decision: Decision, client: &Client) -> Option<bool> {
        let shell = &mut self.shell;
        match decision {
            Decision::Nothing => {}
            Decision::Leave { exit_launcher } => return Some(exit_launcher),
            Decision::ToggleMetrics => {
                self.panel.show_metrics = !self.panel.show_metrics;
                self.refresh_metrics();
            }
            Decision::ToggleHelp => self.panel.show_help = !self.panel.show_help,
            Decision::EndGame => {
                self.end_app = true;
                return Some(false);
            }
            Decision::Sleep => {
                self.sleep = true;
                return Some(false);
            }
            Decision::Stream(LocalAction::FocusLost) => {
                if shell.settings.mute_unfocused {
                    self.sound.output().clear();
                }
            }
            Decision::Stream(LocalAction::FocusGained) => {
                shell
                    .extras
                    .local_clipboard(client, &shell.stage.video, true);
            }
            Decision::Stream(LocalAction::NextDisplay) => shell.extras.next_display(client),
            Decision::Stream(LocalAction::Microphone) => {
                shell.extras.toggle_microphone(client, &shell.audio);
            }
            #[cfg(any(windows, target_os = "macos"))]
            Decision::Stream(LocalAction::BinaryClipboard) => {
                shell.extras.file_menu(&shell.stage.window);
            }
            Decision::Stream(_) => {}
        }
        None
    }

    /// Closes and reopens a decoder that reported a device fault, and asks the host for a
    /// keyframe when the decoder needs one.
    fn check_decoder(&mut self, client: &Client) -> Result<()> {
        let mut health = self.shell.decoder.health();
        if let Health::Reopen(reason) = health {
            if let Some(stream) = client.stream() {
                stream.clear_video_sink();
            }
            let shell = &mut self.shell;
            let reopens = &mut self.reopens;
            shell.decoder.replace_with(|| {
                reopen_decoder(
                    &shell.stage.window,
                    shell.profile,
                    shell.options,
                    shell.settings,
                    reopens,
                    &reason,
                )
            })?;
            self.sinks.0 = attach_sinks(
                client,
                &shell.decoder,
                &self.sound,
                shell.hooks.recorder.as_ref(),
            );
            if shell.options.hdr
                && let Err(error) = shell.decoder.set_hdr_metadata(self.hdr_metadata)
            {
                eprintln!("{error:#}");
            }
            self.report.event("decoder_reopened");
            health = Health::RequestIdr;
        }
        if health == Health::RequestIdr {
            // A closed transport shows up in the next poll.
            let _ = client.send(Input::Idr);
        }
        Ok(())
    }

    /// Adds the frames the decoder received since the last call to the connection's counts.
    pub(super) fn count_received(&mut self) {
        let (frames, bytes) = self.shell.decoder.take_received();
        self.counters.received += frames;
        self.counters.video_bytes += bytes;
        if frames > 0
            && let Some((to_stream, to_frame)) = self.counters.startup(Instant::now())
        {
            self.report.startup(to_stream, to_frame);
        }
    }

    pub(super) fn limit_reached(&self) -> bool {
        self.shell
            .run_limit
            .is_some_and(|limit| self.counters.playback_start.elapsed() >= limit)
    }

    /// The panel's metrics as the report has them now, if the panel shows metrics.
    pub(super) fn refresh_metrics(&mut self) {
        self.panel.metrics_text = self
            .panel
            .show_metrics
            .then(|| self.report.overlay_text(self.shell.profile));
    }

    /// Records a sample of the connection's totals. While recovering there is no decoder
    /// output to count.
    pub(super) fn sample(&mut self, client: &Client, decoded: DecodeStats, recovering: bool) {
        let totals = Totals {
            received: self.counters.received,
            submitted: decoded.submitted,
            presented: presentation_count(&self.shell.decoder, recovering),
            video_bytes: self.counters.video_bytes,
            decode_time: decoded.time,
            decode_wait: decoded.waiting,
            decode_samples: decoded.samples,
            decoder_queue_drops: decoded.queue_drops,
            stream: client.stream_metrics().unwrap_or_default(),
        };
        let sample = self.sampler.sample(
            self.counters.session_start.elapsed(),
            totals,
            self.counters.recovered,
            self.sound.output().queued_ms(),
        );
        self.report.sample(sample);
    }

    /// Once a second while streaming: a sample, the panel's text, the connection warning and
    /// the benchmark line.
    fn second(&mut self, client: &Client) -> Result<()> {
        let decoded = self.shell.decoder.stats();
        self.sample(client, decoded, false);
        self.refresh_metrics();
        if let Some(warning) = self
            .connection
            .second(client.stream_metrics().unwrap_or_default())
        {
            self.shell.extras.notify(warning);
        }
        if let Some(stats) = &mut self.shell.stats {
            write_stats(
                stats,
                client,
                self.counters.started,
                (self.counters.received, self.shell.decoder.presented()),
                decoded,
                self.counters.recovered,
            )?;
        }
        self.counters.last_stats = Instant::now();
        Ok(())
    }

    /// The last sample and benchmark line, and the keys and buttons still held on the host.
    fn finish(mut self, client: &Client, recovering: bool) -> Result<()> {
        if !recovering {
            self.count_received();
        }
        let decoded = if recovering {
            DecodeStats::default()
        } else {
            self.shell.decoder.stats()
        };
        self.sample(client, decoded, recovering);
        if let Some(stats) = &mut self.shell.stats {
            write_stats(
                stats,
                client,
                self.counters.started,
                (
                    self.counters.received,
                    presentation_count(&self.shell.decoder, recovering),
                ),
                decoded,
                self.counters.recovered,
            )?;
        }
        if !recovering && !self.ended_by_host {
            self.shell.controls.release(client)?;
        }
        if let Some(recorder) = &self.shell.hooks.recorder
            && let Err(error) = recorder.write(self.report.codec)
        {
            eprintln!("The test recording was not written: {error:#}");
        }
        Ok(())
    }
}
