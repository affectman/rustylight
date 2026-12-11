//! A running stream: the handshake, the three worker threads and what the caller does with them.
use crate::{
    AudioLayout, Config, ControlClosed, Event, HostTermination, Input, StreamOptions, input,
    media::channel::{MediaChannel, ReceiverKind},
    transport::socket,
};
use crate::{
    control, extensions,
    input_queue::InputQueue,
    mailbox::Mailbox,
    media,
    metrics::{Counters, DecoderReport, StreamMetrics},
    rtsp,
};
use anyhow::{Context, Result, ensure};
use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// See [`Stream::media_sinks`].
pub struct MediaSinks(Arc<Mailbox>);

impl MediaSinks {
    /// Video and audio go to the event queue again; a sink call in progress ends first.
    pub fn clear(&self) {
        self.0.set_video_sink(None);
        self.0.set_audio_sink(None);
    }
}

/// Dropping the stream closes transport only. The host retains its resume window.
pub struct Stream {
    /// Video, audio and host feedback from the worker threads.
    mailbox: Arc<Mailbox>,
    inputs: Arc<InputQueue>,
    stop: Arc<AtomicBool>,
    idr: Arc<AtomicBool>,
    /// Wakes the control thread for a keyframe request or an extension message.
    control_wake: Arc<control::ControlWake>,
    workers: Vec<JoinHandle<()>>,
    metrics: Arc<Counters>,
    audio_layout: AudioLayout,
    host_features: u32,
    extensions: u32,
    display_requests: SyncSender<u32>,
    clipboard: Arc<Mutex<Option<String>>>,
    cursor_mode: Arc<Mutex<Option<bool>>>,
    microphone: SyncSender<extensions::MicrophoneFrame>,
    moved: Arc<AtomicBool>,
}

impl Stream {
    pub fn connect(config: Config) -> Result<Self> {
        Self::connect_with_options(config, StreamOptions::default(), None)
    }

    pub fn connect_with_options(
        config: Config,
        options: StreamOptions,
        remote: Option<SocketAddr>,
    ) -> Result<Self> {
        Self::connect_with_budget(config, options, remote, None, || true)
    }

    /// Connect within an overall deadline and stop between handshake stages on cancellation.
    pub fn connect_with_budget(
        config: Config,
        options: StreamOptions,
        remote: Option<SocketAddr>,
        deadline: Option<Instant>,
        live: impl Fn() -> bool,
    ) -> Result<Self> {
        ensure!(live(), "stream connection cancelled");
        ensure!(
            config.url.bytes().all(|b| !b.is_ascii_control()),
            "invalid stream endpoint"
        );
        ensure!(
            (64..=8192).contains(&config.width)
                && (64..=4320).contains(&config.height)
                && config.width.is_multiple_of(2)
                && config.height.is_multiple_of(2)
                && (1..=360).contains(&config.fps)
                && (100..=500000).contains(&config.bitrate_kbps)
                && matches!(options.audio_channels, 2 | 6 | 8),
            "unsupported stream profile"
        );
        let codec = options.video_codec(config.hevc);
        let endpoints = rtsp::negotiate(&config, options, remote, deadline, &live)?;
        ensure!(live(), "stream connection cancelled");
        let metrics = Arc::new(Counters::default());
        let (control_wake, wakes) = control::ControlWake::new();
        let frame_log = Arc::new(Mutex::new(extensions::FrameLog::default()));
        let (display_requests, displays) = mpsc::sync_channel(4);
        let clipboard = Arc::new(Mutex::new(None));
        let cursor_mode = Arc::new(Mutex::new(None));
        let (microphone, audio_outgoing) = mpsc::sync_channel(control::MICROPHONE_QUEUE);
        let invalidate = Arc::new(Mutex::new(None));
        let moved = Arc::new(AtomicBool::new(false));
        let control_extensions = control::Extensions {
            mask: options.extensions,
            displays,
            clipboard: clipboard.clone(),
            microphone: audio_outgoing,
            frames: frame_log.clone(),
            moved: moved.clone(),
            invalidate: invalidate.clone(),
            cursor_mode: cursor_mode.clone(),
        };
        let audio = MediaChannel {
            socket: socket(endpoints.audio.0, 256 * 1024)?,
            binding: endpoints.audio.1,
            receiver: ReceiverKind::Audio(media::AudioReceiver::new(
                endpoints
                    .encrypted_audio
                    .then_some((config.key, config.key_id)),
            )),
            codec,
            metrics: metrics.clone(),
            control_wake: control_wake.clone(),
            invalidate: invalidate.clone(),
        };
        let mut video_receiver =
            media::VideoReceiver::new(endpoints.encrypted_video.then_some(config.key))
                .with_rfi(endpoints.reference_invalidation);
        if options.extensions & extensions::LATENCY_PROBE != 0 {
            video_receiver = video_receiver.with_frame_log(frame_log);
        }
        let video = MediaChannel {
            socket: socket(endpoints.video.0, 4 * 1024 * 1024)?,
            binding: endpoints.video.1,
            receiver: ReceiverKind::Video(Box::new(video_receiver)),
            codec,
            metrics: metrics.clone(),
            control_wake: control_wake.clone(),
            invalidate,
        };
        let control = control::Control::connect(
            socket(endpoints.control.0, 128 * 1024)?,
            endpoints.control.1,
            &config.key,
            deadline,
            &live,
        )
        .context("starting the UDP control channel")?;
        let inputs = Arc::new(InputQueue::new(256));
        let mut session = Self {
            mailbox: Mailbox::new(),
            inputs: inputs.clone(),
            stop: Arc::default(),
            idr: Arc::default(),
            control_wake: control_wake.clone(),
            workers: Vec::new(),
            metrics,
            audio_layout: endpoints.audio_layout,
            host_features: endpoints.host_features,
            extensions: options.extensions,
            display_requests,
            clipboard,
            cursor_mode,
            microphone,
            moved,
        };
        let control_metrics = session.metrics.clone();
        session.spawn("control", move |events, idr, stop| {
            control.run(
                inputs,
                idr,
                stop,
                control_metrics,
                control_extensions,
                control_wake,
                wakes,
                |event| events.control(event),
            )
        })?;
        session.spawn("audio", move |events, idr, stop| {
            audio.run(events, idr, stop)
        })?;
        session.spawn("video", move |events, idr, stop| {
            video.run(events, idr, stop)
        })?;
        ensure!(live(), "stream connection cancelled");
        Ok(session)
    }

    pub fn audio_layout(&self) -> &AudioLayout {
        &self.audio_layout
    }

    /// Install a wakeup for consumers driven by their own event loop. The hook must return
    /// promptly and cannot poll the same stream. It is invoked once for already queued events.
    pub fn set_event_waker(&self, wake: impl Fn() + Send + Sync + 'static) -> Result<()> {
        self.mailbox
            .set_waker(Box::new(wake))
            .map_err(|_| anyhow::anyhow!("stream event wakeup already registered"))
    }

    /// Video frames go straight to `sink` on the stream's receiving thread, so a consumer whose
    /// own thread stalls (a window being dragged) keeps decoding. `sink` returns false when its
    /// queue is full: the stream then drops frames until a keyframe and asks the host for one,
    /// as it does for its own queue. It must return promptly.
    pub fn set_video_sink(&self, sink: impl Fn(Vec<u8>) -> bool + Send + Sync + 'static) {
        self.mailbox.set_video_sink(Some(Box::new(sink)));
    }

    /// Video goes to [`Self::recv_timeout`] again.
    pub fn clear_video_sink(&self) {
        self.mailbox.set_video_sink(None);
    }

    /// Audio packets go straight to `sink` on the stream's receiving thread, like
    /// [`Self::set_video_sink`], so sound keeps playing while the consumer's thread is busy.
    pub fn set_audio_sink(&self, sink: impl Fn(Vec<u8>) + Send + Sync + 'static) {
        self.mailbox.set_audio_sink(Some(Box::new(sink)));
    }

    /// Removes both media sinks later, from code that does not hold the stream: a consumer drops
    /// what its sinks use (an audio device) only after this.
    pub fn media_sinks(&self) -> MediaSinks {
        MediaSinks(self.mailbox.clone())
    }

    pub fn supports_touch_input(&self) -> bool {
        self.host_features & 1 != 0
    }

    /// Rustyshine extensions enabled for this stream.
    pub fn extensions(&self) -> u32 {
        self.extensions
    }

    /// A connection-scoped check for separately owned background work.
    pub fn liveness(&self) -> impl Fn() -> bool + Send + Sync + use<> {
        let stop = self.stop.clone();
        let moved = self.moved.clone();
        move || !stop.load(Ordering::Acquire) && !moved.load(Ordering::Acquire)
    }

    /// The host handed this session to another device; recovery must not resume it.
    pub fn moved(&self) -> bool {
        self.moved.load(Ordering::Acquire)
    }

    fn ensure_extension(&self, bit: u32) -> Result<()> {
        ensure!(
            self.extensions & bit != 0,
            "the host did not enable this feature"
        );
        ensure!(
            !self.stop.load(Ordering::Acquire) && !self.moved(),
            ControlClosed
        );
        Ok(())
    }

    /// Put text on the host clipboard (Rustyshine clipboard extension).
    pub fn set_clipboard(&self, text: String) -> Result<()> {
        ensure!(
            text.len() <= extensions::CLIPBOARD_LIMIT,
            "clipboard text is too large"
        );
        self.ensure_extension(extensions::CLIPBOARD)?;
        *self.clipboard.lock().expect("clipboard slot poisoned") = Some(text);
        self.control_wake.signal();
        Ok(())
    }

    /// Tell the host who draws the pointer: this client as its own cursor (true), or the host
    /// in the picture. Only the latest value waits to be sent.
    pub fn set_cursor_mode(&self, client_draws: bool) -> Result<()> {
        self.ensure_extension(extensions::CLIENT_CURSOR)?;
        *self.cursor_mode.lock().expect("cursor mode slot poisoned") = Some(client_draws);
        self.control_wake.signal();
        Ok(())
    }

    /// Capture another host monitor from `Event::Displays`.
    pub fn select_display(&self, id: u32) -> Result<()> {
        self.ensure_extension(extensions::DISPLAY_SELECT)?;
        match self.display_requests.try_send(id) {
            Ok(()) => {
                self.control_wake.signal();
                Ok(())
            }
            Err(TrySendError::Full(_)) => anyhow::bail!("the control channel is busy"),
            Err(TrySendError::Disconnected(_)) => Err(ControlClosed.into()),
        }
    }

    /// One 48 kHz mono Opus packet from the client microphone.
    pub fn send_microphone(&self, sequence: u16, opus: Vec<u8>) -> Result<()> {
        ensure!(opus.len() <= 998, "microphone packet is too large");
        self.ensure_extension(extensions::MICROPHONE)?;
        match self.microphone.try_send((sequence, opus)) {
            Ok(()) => {
                self.control_wake.signal();
                Ok(())
            }
            Err(TrySendError::Full(_)) => Ok(()),
            Err(TrySendError::Disconnected(_)) => Err(ControlClosed.into()),
        }
    }

    fn spawn(
        &mut self,
        name: &'static str,
        run: impl FnOnce(&Mailbox, Arc<AtomicBool>, Arc<AtomicBool>) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let stop = self.stop.clone();
        let idr = self.idr.clone();
        let producer = self.mailbox.producer();
        let inputs = self.inputs.clone();
        self.workers.push(
            thread::Builder::new()
                .name(format!("stream-{name}"))
                .spawn(move || {
                    crate::scheduling::raise_current_thread();
                    struct CloseOnExit(Arc<InputQueue>);
                    impl Drop for CloseOnExit {
                        fn drop(&mut self) {
                            self.0.close();
                        }
                    }
                    let _close = CloseOnExit(inputs);
                    // A panic in one worker would otherwise leave the others running with no
                    // error for the consumer: it ends the stream like an error does.
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        run(&producer, idr, stop.clone())
                    }))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("internal error")));
                    if let Err(e) = result
                        && !stop.swap(true, Ordering::AcqRel)
                    {
                        producer.end(match e.downcast_ref::<HostTermination>() {
                            Some(termination) => Event::HostEnded(*termination),
                            None => Event::Error(format!("{name}: {e:#}")),
                        });
                    }
                })
                .context("starting stream worker")?,
        );
        Ok(())
    }

    pub fn recv_timeout(&self, duration: Duration) -> Result<Event, RecvTimeoutError> {
        let (queued, event) = self.mailbox.recv(duration)?;
        if let Some(queued) = queued {
            self.metrics.dequeue(queued.elapsed());
        }
        Ok(event)
    }

    pub fn metrics(&self) -> StreamMetrics {
        self.metrics.snapshot()
    }

    /// Where the application reports what its decoder does with the video. The network
    /// reports carry it to a Rustyshine host, which can then tell a client that cannot keep
    /// up from a network that loses packets.
    pub fn decoder_report(&self) -> DecoderReport {
        DecoderReport(self.metrics.clone())
    }

    pub fn send(&self, event: Input) -> Result<()> {
        deliver(
            &self.inputs,
            &self.stop,
            &self.moved,
            &self.idr,
            &self.control_wake,
            self.supports_touch_input(),
            event,
        )
    }

    /// [`Stream::send`] for other threads. See [`InputSender`].
    pub fn input_sender(&self) -> InputSender {
        InputSender {
            inputs: self.inputs.clone(),
            stop: self.stop.clone(),
            moved: self.moved.clone(),
            idr: self.idr.clone(),
            control_wake: self.control_wake.clone(),
            touch: self.supports_touch_input(),
        }
    }
}

/// Sends input to this stream's control thread from any thread, as [`Stream::send`] does: a UI
/// thread hands an event over at once instead of waiting for the thread that owns the stream and
/// pumps its media. Once the stream ends or moves to another device, sending fails with
/// [`ControlClosed`].
#[derive(Clone)]
pub struct InputSender {
    inputs: Arc<InputQueue>,
    stop: Arc<AtomicBool>,
    moved: Arc<AtomicBool>,
    idr: Arc<AtomicBool>,
    control_wake: Arc<control::ControlWake>,
    touch: bool,
}

impl InputSender {
    pub fn send(&self, event: Input) -> Result<()> {
        deliver(
            &self.inputs,
            &self.stop,
            &self.moved,
            &self.idr,
            &self.control_wake,
            self.touch,
            event,
        )
    }
}

fn deliver(
    inputs: &InputQueue,
    stop: &AtomicBool,
    moved: &AtomicBool,
    idr: &AtomicBool,
    control_wake: &control::ControlWake,
    touch: bool,
    event: Input,
) -> Result<()> {
    if stop.load(Ordering::Acquire) || moved.load(Ordering::Acquire) {
        return Err(ControlClosed.into());
    }
    input::validate(&event)?;
    ensure!(
        !matches!(event, Input::Pen(_) | Input::Touch { .. }) || touch,
        "host does not support native pen and touch input"
    );
    if matches!(event, Input::Idr) {
        idr.store(true, Ordering::Relaxed);
        control_wake.signal();
        return Ok(());
    }
    Ok(inputs.push(event)?)
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.mailbox.close();
        self.inputs.close();
        for task in self.workers.drain(..) {
            let _ = task.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VideoCodec;

    #[test]
    fn extensions_keep_latest_clipboard_and_isolate_backpressure_by_media_type() {
        let (displays, queued) = mpsc::sync_channel(1);
        let (microphone, audio) = mpsc::sync_channel(1);
        let mut stream = test_stream(displays);
        stream.microphone = microphone;
        stream.extensions =
            extensions::CLIPBOARD | extensions::DISPLAY_SELECT | extensions::MICROPHONE;
        stream.set_clipboard("queued".into()).unwrap();
        stream.select_display(1).unwrap();
        assert!(stream.select_display(2).is_err());
        stream.set_clipboard("latest".into()).unwrap();
        assert_eq!(
            stream.clipboard.lock().unwrap().take().as_deref(),
            Some("latest")
        );
        assert!(stream.send_microphone(0, vec![1]).is_ok());
        assert!(stream.send_microphone(1, vec![2]).is_ok());
        assert_eq!(audio.try_recv().unwrap(), (0, vec![1]));
        assert!(audio.try_recv().is_err());
        assert_eq!(queued.try_recv().unwrap(), 1);
        stream.select_display(2).unwrap();
        assert_eq!(queued.try_recv().unwrap(), 2);
    }

    fn test_stream(display_requests: SyncSender<u32>) -> Stream {
        Stream {
            mailbox: Mailbox::new(),
            inputs: Arc::new(InputQueue::new(1)),
            stop: Arc::default(),
            idr: Arc::default(),
            control_wake: control::ControlWake::new().0,
            workers: Vec::new(),
            metrics: Arc::default(),
            audio_layout: AudioLayout {
                streams: 1,
                coupled_streams: 1,
                mapping: vec![0, 1],
            },
            host_features: 0,
            extensions: 0,
            display_requests,
            clipboard: Arc::default(),
            cursor_mode: Arc::default(),
            microphone: mpsc::sync_channel(1).0,
            moved: Arc::default(),
        }
    }

    #[test]
    fn another_thread_sends_input_until_the_stream_stops() {
        let mut stream = test_stream(mpsc::sync_channel(1).0);
        stream.inputs = Arc::new(InputQueue::new(4));
        let sender = stream.input_sender();
        thread::spawn({
            let sender = sender.clone();
            move || {
                sender.send(Input::Key {
                    code: 0x41,
                    down: true,
                })
            }
        })
        .join()
        .unwrap()
        .unwrap();
        assert!(matches!(
            stream.inputs.pop(),
            Some(Input::Key {
                code: 0x41,
                down: true
            })
        ));
        // The host has no touch: the sender refuses it like the stream does.
        let touch = Input::Touch {
            action: 1,
            pointer: 0,
            x: 0.5,
            y: 0.5,
            pressure: 1.0,
        };
        assert!(sender.send(touch).is_err());
        stream.stop.store(true, Ordering::Release);
        let error = sender
            .send(Input::Key {
                code: 0x41,
                down: false,
            })
            .unwrap_err();
        assert!(error.downcast_ref::<ControlClosed>().is_some());
    }

    #[test]
    fn decoder_recovery_requires_a_random_access_picture() {
        assert!(VideoCodec::H264.is_random_access(&[0, 0, 0, 1, 0x67, 0, 0, 1, 0x65]));
        assert!(!VideoCodec::H264.is_random_access(&[0, 0, 1, 0x41]));
        assert!(VideoCodec::Hevc.is_random_access(&[0, 0, 1, 0x26, 1]));
        assert!(!VideoCodec::Hevc.is_random_access(&[0, 0, 1, 0x02, 1]));
    }
}
