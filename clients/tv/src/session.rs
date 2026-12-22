//! One session on a TV, from the start on the host to its end, driven by the UI thread.
//!
//! The UI thread never waits on the network: the start and every resume attempt run on a copy
//! of the client on their own thread ([`Client::prepare_begin`], [`Client::prepare_resume`])
//! and come back through a channel the next [`Session::tick`] reads. While the stream is up the
//! UI thread owns the client, so input goes to the host without a hop. Video and audio never
//! pass through here: the platform's [`Media`] takes them on the stream's receiving threads.
use crate::settings::Agreed;
use anyhow::{Result, anyhow};
use rustylight_app::{Begin, Client, Event, Input, terminal_resume_error, user_error};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

/// How long a lost connection is tried again, as on the desktop.
pub const RECOVERY_WINDOW: Duration = Duration::from_secs(60);
const RETRY_PAUSE: Duration = Duration::from_secs(1);

/// The platform's decoders.
pub trait Media {
    /// The stream is up (first time or after a resume): open the decoders for it and attach
    /// them to the stream with `Stream::set_video_sink` / `set_audio_sink`.
    fn attach(&mut self, client: &Client, agreed: &Agreed) -> Result<()>;
    /// The stream is gone: detach and close the decoders.
    fn detach(&mut self, client: &Client);
    /// The host switched HDR on or off; `metadata` as `HdrMetadata::static_info_fields`.
    fn hdr(&mut self, enabled: bool, metadata: Option<[u16; 12]>);
}

/// What the launcher asked for.
#[derive(Clone, Debug)]
pub struct Plan {
    pub app: i32,
    pub begin: Begin,
    pub agreed: Agreed,
    /// Close the app on the host when the session ends.
    pub auto_end_app: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The host is starting the app.
    Connecting,
    Streaming,
    /// The connection was lost; resumed until `until`.
    Recovering {
        until: Instant,
        reason: String,
    },
}

/// What the user leaves behind on the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leave {
    /// The session, to come back to.
    Session,
    /// Nothing: the game ends as well.
    EndGame,
    /// A computer that goes to sleep, with the game still open.
    Sleep,
}

/// How a session ended.
pub enum Outcome {
    /// The user left; the client goes back to be finished and stored.
    Left { client: Client, leave: Leave },
    /// The session could not start or went away; the message is for the user.
    Failed {
        client: Option<Client>,
        message: String,
    },
}

pub struct Session {
    plan: Plan,
    phase: Phase,
    client: Option<Client>,
    begin: Option<Receiver<(Client, Result<()>)>>,
    resume: Option<Receiver<Result<Client>>>,
    /// The attempt in flight gives up when this turns true.
    cancelled: Arc<AtomicBool>,
    next_attempt: Instant,
    notice: Option<String>,
}

impl Session {
    /// Starts the stream on its own thread. `client` has the host selected (`inspect`).
    pub fn begin(client: &Client, plan: Plan) -> Result<Self> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let live = {
            let cancelled = cancelled.clone();
            move || !cancelled.load(Ordering::Relaxed)
        };
        let start = client.prepare_begin(
            plan.begin,
            plan.app,
            plan.agreed.profile,
            plan.agreed.options,
            live,
        )?;
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("session-begin".into())
            .spawn(move || {
                let _ = tx.send(start());
            })?;
        let notice = plan
            .agreed
            .hdr_dropped
            .then(|| "HDR недоступен для этого кодека: поток будет в SDR".to_owned());
        Ok(Self {
            plan,
            phase: Phase::Connecting,
            client: None,
            begin: Some(rx),
            resume: None,
            cancelled,
            next_attempt: Instant::now(),
            notice,
        })
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    /// The client while the stream is up, for controllers and input.
    pub fn client(&self) -> Option<&Client> {
        match self.phase {
            Phase::Streaming => self.client.as_ref(),
            _ => None,
        }
    }

    /// A short message for the overlay, taken once.
    pub fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    /// Sends input while the stream is up; dropped otherwise.
    pub fn send(&self, input: Input) {
        if let Some(client) = self.client()
            && let Err(error) = client.send(input)
        {
            log::debug!("Input not sent: {error:#}");
        }
    }

    /// One pass on the UI thread. Events the session does not handle itself (controller
    /// feedback, clipboard, metrics) go to `other`.
    pub fn tick(
        &mut self,
        media: &mut dyn Media,
        now: Instant,
        other: &mut dyn FnMut(Event),
    ) -> Option<Outcome> {
        match self.phase.clone() {
            Phase::Connecting => self.connecting(media),
            Phase::Streaming => self.streaming(media, now, other),
            Phase::Recovering { until, reason } => self.recovering(media, now, until, &reason),
        }
    }

    /// The user leaves (Back, the session menu). While connecting, the start is given up.
    pub fn leave(mut self, media: &mut dyn Media, leave: Leave) -> Outcome {
        self.cancelled.store(true, Ordering::Relaxed);
        match self.client.take() {
            Some(mut client) => {
                if self.phase == Phase::Streaming {
                    media.detach(&client);
                }
                client.disconnect();
                Outcome::Left { client, leave }
            }
            None => Outcome::Failed {
                client: None,
                message: String::new(),
            },
        }
    }

    /// The session cannot go on (the TV took the decoder away): the stream is closed and
    /// `message` is for the user. The session holds nothing afterwards.
    pub fn abort(&mut self, media: &mut dyn Media, message: &str) -> Outcome {
        self.cancelled.store(true, Ordering::Relaxed);
        let client = self.client.take().map(|mut client| {
            if self.phase == Phase::Streaming {
                media.detach(&client);
            }
            client.disconnect();
            client
        });
        Outcome::Failed {
            client,
            message: message.to_owned(),
        }
    }

    fn connecting(&mut self, media: &mut dyn Media) -> Option<Outcome> {
        let (client, result) = match self.begin.as_ref()?.try_recv() {
            Ok(done) => done,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => {
                return Some(failed(None, anyhow!("Сбой запуска сеанса")));
            }
        };
        self.begin = None;
        if let Err(error) = result {
            return Some(failed(Some(client), error));
        }
        if let Err(error) = media.attach(&client, &self.plan.agreed) {
            let mut client = client;
            client.disconnect();
            return Some(failed(Some(client), error));
        }
        self.client = Some(client);
        self.phase = Phase::Streaming;
        None
    }

    fn streaming(
        &mut self,
        media: &mut dyn Media,
        now: Instant,
        other: &mut dyn FnMut(Event),
    ) -> Option<Outcome> {
        loop {
            let event = match self.client.as_ref()?.poll(Duration::ZERO) {
                Ok(Some(event)) => event,
                Ok(None) => return None,
                Err(_) if self.moved() => Event::SessionMoved,
                Err(error) => return self.lose(media, now, format!("{error:#}")),
            };
            match event {
                // The sinks take media; a frame here was queued before they were attached.
                Event::Video(_) | Event::Audio(_) => {}
                Event::HdrMode(mode) => media.hdr(
                    mode.enabled,
                    mode.metadata.map(|metadata| metadata.static_info_fields()),
                ),
                Event::SessionMoved => {
                    let client = self.detached(media);
                    return Some(Outcome::Failed {
                        client,
                        message: "Сеанс продолжен на другом устройстве".into(),
                    });
                }
                Event::HostEnded(ended) => {
                    let client = self.detached(media);
                    return Some(failed(client, anyhow::Error::new(ended)));
                }
                Event::Error(_) if self.moved() => {
                    let client = self.detached(media);
                    return Some(Outcome::Failed {
                        client,
                        message: "Сеанс продолжен на другом устройстве".into(),
                    });
                }
                Event::Error(reason) => return self.lose(media, now, reason),
                other_event => other(other_event),
            }
        }
    }

    fn recovering(
        &mut self,
        media: &mut dyn Media,
        now: Instant,
        until: Instant,
        reason: &str,
    ) -> Option<Outcome> {
        if let Some(attempt) = &self.resume {
            match attempt.try_recv() {
                Err(TryRecvError::Empty) => return None,
                Ok(Ok(client)) => {
                    self.resume = None;
                    if let Err(error) = media.attach(&client, &self.plan.agreed) {
                        let mut client = client;
                        client.disconnect();
                        return Some(failed(Some(client), error));
                    }
                    self.client = Some(client);
                    self.phase = Phase::Streaming;
                    self.notice = Some("Соединение восстановлено".into());
                    return None;
                }
                Ok(Err(error)) if terminal_resume_error(&error) => {
                    self.resume = None;
                    return Some(failed(self.client.take(), error));
                }
                Ok(Err(error)) => {
                    log::info!("Resume attempt failed: {error:#}");
                    self.resume = None;
                    self.next_attempt = now + RETRY_PAUSE;
                }
                Err(TryRecvError::Disconnected) => {
                    self.resume = None;
                    self.next_attempt = now + RETRY_PAUSE;
                }
            }
        }
        if now >= until {
            return Some(Outcome::Failed {
                client: self.client.take(),
                message: format!("Связь прервана: {reason}. Окно восстановления истекло."),
            });
        }
        if now >= self.next_attempt
            && let Some(client) = &self.client
        {
            let cancelled = self.cancelled.clone();
            let attempt = client.prepare_resume(
                self.plan.app,
                self.plan.agreed.profile,
                self.plan.agreed.options,
                until,
                move || !cancelled.load(Ordering::Relaxed),
            );
            match attempt {
                Ok(resume) => {
                    let (tx, rx) = mpsc::channel();
                    let spawned =
                        thread::Builder::new()
                            .name("session-resume".into())
                            .spawn(move || {
                                let _ = tx.send(resume());
                            });
                    match spawned {
                        Ok(_) => self.resume = Some(rx),
                        Err(error) => return Some(failed(self.client.take(), error.into())),
                    }
                }
                Err(error) => return Some(failed(self.client.take(), error)),
            }
        }
        None
    }

    /// The host handed the session to another device: whatever broke the stream, there is
    /// nothing to resume.
    fn moved(&self) -> bool {
        self.client
            .as_ref()
            .and_then(Client::stream)
            .is_some_and(|stream| stream.moved())
    }

    /// The connection was lost: close what is left and start trying to resume.
    fn lose(&mut self, media: &mut dyn Media, now: Instant, reason: String) -> Option<Outcome> {
        log::warn!("Stream lost: {reason}");
        if let Some(client) = self.client.as_mut() {
            media.detach(client);
            client.disconnect();
        }
        self.phase = Phase::Recovering {
            until: now + RECOVERY_WINDOW,
            reason,
        };
        self.next_attempt = now;
        self.notice = Some("Восстанавливаем соединение…".into());
        None
    }

    fn detached(&mut self, media: &mut dyn Media) -> Option<Client> {
        let mut client = self.client.take()?;
        media.detach(&client);
        client.disconnect();
        Some(client)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // An attempt still running gives up at its next check.
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

fn failed(client: Option<Client>, error: anyhow::Error) -> Outcome {
    Outcome::Failed {
        client,
        message: user_error(&error),
    }
}

/// After the session, on a worker thread: what the user asked of the host when leaving.
pub fn finish(client: &mut Client, app: i32, leave: Leave) -> Result<()> {
    match leave {
        Leave::Session => {}
        Leave::EndGame => {
            // The app may have closed itself, or never started: that is the wanted outcome.
            client.end_session_app(app)?;
        }
        Leave::Sleep => client.sleep_host()?,
    }
    Ok(())
}
