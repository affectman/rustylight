//! The recovering phase: the connection was lost, the window stays, and the session is resumed
//! in the background within a minute.
use super::{
    decoder::{attach_sinks, decoder_for_audio, open_decoder},
    diagnostics::Totals,
    events::{Phase, decide},
    hints,
    panel::chord,
    report::presentation_count,
    session::{Session, Step},
};
use anyhow::{Result, anyhow, ensure};
use rustylight_app::Client;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// Tells the attempts started with it to give up: when asked to, and when it goes.
#[derive(Default)]
pub(super) struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub(super) fn set(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub(super) fn is_set(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// For an attempt's thread: false once the attempt should stop.
    pub(super) fn live(&self) -> impl Fn() -> bool + Send + use<> {
        let cancelled = self.0.clone();
        move || !cancelled.load(Ordering::Acquire)
    }
}

impl Drop for Cancel {
    fn drop(&mut self) {
        self.set();
    }
}

/// One loss of the connection, from the last packet to the resumed stream or the deadline.
pub(super) struct Recovery {
    reason: String,
    until: Instant,
    /// When the next attempt may start: a second after a failed one.
    next: Instant,
    cancel: Cancel,
    attempt: Option<JoinHandle<Result<Client>>>,
    last_notice: Option<Instant>,
}

impl Session<'_> {
    /// Closes what is left of the stream and frees the pointer and keyboard: the user can reach
    /// other windows and use local shortcuts while it reconnects.
    pub(super) fn enter_recovery(&mut self, client: &mut Client, reason: String) -> Recovery {
        self.count_received();
        let decoded = self.shell.decoder.stats();
        self.sample(client, decoded, false);
        self.report.event("reconnecting");
        self.sampler.reset_connection();
        self.counters.received = 0;
        self.counters.video_bytes = 0;
        self.counters.recovered += 1;
        client.disconnect();
        // The menu's entries need the stream; the shortcuts that leave still work.
        self.shell.menu.close();
        self.shell.extras.connection_lost();
        self.shell.pads.stop_feedback();
        self.shell.controls.connection_lost();
        if let Err(error) = self
            .shell
            .controls
            .release_grab(&mut self.shell.stage.window)
        {
            eprintln!("{error:#}");
        }
        self.sound.output().clear();
        Recovery {
            reason,
            until: Instant::now() + Duration::from_secs(60),
            next: Instant::now(),
            cancel: Cancel::default(),
            attempt: None,
            last_notice: None,
        }
    }

    /// One pass of the recovering phase: the panel and the countdown, the window's events, then
    /// the attempt that runs, or the next one.
    pub(super) fn recovery_pass(
        &mut self,
        client: &mut Client,
        recovery: &mut Recovery,
    ) -> Result<Step> {
        self.report.latest = self.sampler.sample(
            self.counters.session_start.elapsed(),
            Totals {
                presented: presentation_count(&self.shell.decoder, true),
                ..Totals::default()
            },
            self.counters.recovered,
            0.,
        );
        if self.counters.last_stats.elapsed() >= Duration::from_secs(1) {
            self.report.sample(self.report.latest.clone());
            self.refresh_metrics();
            self.counters.last_stats = Instant::now();
        }
        self.overlay.update(
            &self.shell.stage.window,
            &self.shell.decoder,
            self.shell.extras.notice().as_deref(),
            self.panel.metrics_text.as_deref(),
        );
        // Refreshed faster than the notice expires, so it stays up while waiting.
        if recovery
            .last_notice
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
        {
            let left = recovery
                .until
                .saturating_duration_since(Instant::now())
                .as_secs();
            self.shell.extras.notify(format!(
                "Восстанавливаем соединение… {left} с. {} — отключиться",
                chord('Q')
            ));
            recovery.last_notice = Some(Instant::now());
        }
        if self.limit_reached() {
            return Ok(Step::Leave {
                exit_launcher: false,
            });
        }
        let mut focus = self.shell.focus_event();
        while let Some(event) = self.shell.next_event(&mut focus) {
            let action = self.shell.dispatch(event, None)?;
            if let Some(exit_launcher) = self.apply(decide(Phase::Recovering, action), client) {
                return Ok(Step::Leave { exit_launcher });
            }
        }
        let expired = Instant::now() >= recovery.until;
        if let Some(finished) = recovery.attempt.take_if(|task| task.is_finished()) {
            match finished
                .join()
                .map_err(|_| anyhow!("Сбой восстановления сеанса"))?
            {
                Ok(resumed) => {
                    *client = resumed;
                    self.restore(client)?;
                    return Ok(Step::Resumed);
                }
                Err(error) if rustylight_app::terminal_resume_error(&error) => {
                    return Err(error);
                }
                Err(_) => {}
            }
            recovery.next = Instant::now() + Duration::from_secs(1);
        }
        // Checked after a finished attempt is collected, so one that made it in time counts.
        ensure!(
            !expired,
            "Связь прервана: {}. Окно восстановления истекло.",
            recovery.reason
        );
        if recovery.attempt.is_none() && Instant::now() >= recovery.next {
            let resume = client.prepare_resume(
                self.app,
                self.shell.profile,
                self.shell.options,
                recovery.until,
                recovery.cancel.live(),
            )?;
            recovery.attempt = Some(
                std::thread::Builder::new()
                    .name("stream-resume".into())
                    .spawn(resume)?,
            );
        }
        std::thread::sleep(Duration::from_millis(40));
        Ok(Step::Continue)
    }

    /// The stream is back: a decoder and sinks for it, the controllers announced again, the
    /// window's focus and grab as they are now.
    fn restore(&mut self, client: &Client) -> Result<()> {
        let shell = &mut self.shell;
        shell.decoder.replace_with(|| {
            open_decoder(
                &shell.stage.window,
                shell.profile,
                shell.options,
                shell.settings,
            )
        })?;
        self.sound
            .set_decoder(decoder_for_audio(client, shell.settings.audio_channels)?);
        shell.wakeup.attach(client);
        self.sinks.0 = attach_sinks(
            client,
            &shell.decoder,
            &self.sound,
            shell.hooks.recorder.as_ref(),
        );
        shell.pads.rescan()?;
        shell.pads.announce_all(client)?;
        shell.controls.sync(&mut shell.stage.window)?;
        shell.extras.notify("Соединение восстановлено".into());
        // The capture closed with the connection: it comes back by the user's choice, or a line
        // says that it is off.
        if shell.extras.take_microphone_wanted() {
            let line = hints::microphone(shell, client);
            shell.extras.show_hints(line.as_slice(), hints::SHOWN);
        }
        self.report.event("resumed");
        self.connection.reset();
        self.counters.video_bytes = 0;
        self.counters.started = Instant::now();
        self.counters.received = 0;
        Ok(())
    }
}
