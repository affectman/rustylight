//! The control channel of a stream: input and requests to the host, feedback and extension
//! messages from it. [`enet`] carries the bytes, [`wire`] seals them and says what they mean,
//! and the loop here decides what is sent next.
mod enet;
#[cfg(test)]
mod tests;
mod wire;

use crate::{
    Event, Input,
    extensions::{self as ext, Chunker, FrameLog, MicrophoneFrame},
    input::{InputState, Message},
    input_queue::InputQueue,
    metrics::Counters,
    rtsp::cipher,
};
use anyhow::{Context, Result, bail};
use enet::{DISCONNECT_GRACE, Enet, timed_out};
use ring::aead::LessSafeKey;
use std::{
    collections::VecDeque,
    net::UdpSocket,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};
use wire::{
    Conversation, HostMessage, ReportBase, host_message, invalidate_references, network_report,
    seal,
};

/// Rustyshine extension state shared with the stream.
pub(crate) struct Extensions {
    pub mask: u32,
    pub displays: Receiver<u32>,
    pub clipboard: Arc<Mutex<Option<String>>>,
    pub microphone: Receiver<MicrophoneFrame>,
    pub frames: Arc<Mutex<FrameLog>>,
    pub moved: Arc<AtomicBool>,
    /// Lost frames to invalidate on the host (reference frame invalidation).
    pub invalidate: Arc<Mutex<Option<(u32, u32)>>>,
    /// Whether the client draws the pointer, waiting to be told to the host.
    pub cursor_mode: Arc<Mutex<Option<bool>>>,
}

const REPORT_INTERVAL: Duration = Duration::from_millis(500);

#[cfg(test)]
impl Extensions {
    fn none() -> Self {
        Self {
            mask: 0,
            displays: std::sync::mpsc::channel().1,
            clipboard: Arc::default(),
            microphone: std::sync::mpsc::channel().1,
            frames: Arc::default(),
            moved: Arc::default(),
            invalidate: Arc::default(),
            cursor_mode: Arc::default(),
        }
    }
}

/// Room in the window kept for input while extension messages (clipboard chunks) are sent.
const INPUT_RESERVE: u16 = 16;
pub(crate) const MICROPHONE_QUEUE: usize = 8;
const KEEPALIVE: Duration = Duration::from_millis(100);
const IDR_INTERVAL: Duration = Duration::from_millis(100);
/// The receive thread re-checks for shutdown this often.
const RECEIVE_POLL: Duration = Duration::from_millis(100);
/// The longest the control loop sleeps without anything to do.
const MAX_WAIT: Duration = Duration::from_millis(50);
/// How often outstanding latency probes look for their frame.
const PROBE_POLL: Duration = Duration::from_millis(5);

/// What wakes the control loop: a datagram from the receive thread, or new outgoing work.
pub(crate) enum Wake {
    Datagram(Vec<u8>),
    Signal,
    Failed(std::io::Error),
}

/// Shared by everything that queues outgoing control work (input, keyframe requests,
/// clipboard, display selection, microphone). Input is sent the moment it is queued instead
/// of after the next socket timeout; signals while one is pending fold into it.
pub(crate) struct ControlWake {
    pending: AtomicBool,
    tx: Sender<Wake>,
}

impl ControlWake {
    pub(crate) fn new() -> (Arc<Self>, Receiver<Wake>) {
        let (tx, rx) = mpsc::channel();
        (
            Arc::new(Self {
                pending: AtomicBool::new(false),
                tx,
            }),
            rx,
        )
    }

    pub(crate) fn signal(&self) {
        if !self.pending.swap(true, Ordering::AcqRel) {
            let _ = self.tx.send(Wake::Signal);
        }
    }
}

pub(crate) struct Control {
    enet: Enet<HostMessage>,
    key: LessSafeKey,
    crypto_seq: u32,
    conversation: Conversation,
}

/// What the control loop has queued and when it last sent each periodic message.
struct Outgoing {
    state: InputState,
    commands: VecDeque<Message>,
    /// Clipboard chunks and display requests yield to input.
    extension_messages: VecDeque<Message>,
    chunker: Chunker,
    encoded: Vec<Message>,
    alive: Instant,
    last_idr: Instant,
    last_report: Instant,
    report_base: ReportBase,
}

impl Outgoing {
    fn new() -> Self {
        Self {
            state: InputState::default(),
            commands: VecDeque::new(),
            extension_messages: VecDeque::new(),
            chunker: Chunker::default(),
            encoded: Vec::new(),
            alive: Instant::now(),
            last_idr: Instant::now() - Duration::from_secs(1),
            last_report: Instant::now(),
            report_base: ReportBase::default(),
        }
    }
}

impl Control {
    /// A channel over a peer that has not shaken hands.
    fn over(enet: Enet<HostMessage>, key: &[u8; 16]) -> Self {
        Self {
            enet,
            key: cipher(key),
            crypto_seq: 0,
            conversation: Conversation::new(),
        }
    }

    pub fn connect(
        socket: UdpSocket,
        word: u32,
        key: &[u8; 16],
        deadline: Option<Instant>,
        live: &dyn Fn() -> bool,
    ) -> Result<Self> {
        let mut client = Self::over(Enet::connect(socket, word, deadline, live)?, key);
        client.queue(&Message::command(0x0307))?;
        Ok(client)
    }

    /// The next sequence number under the session key.
    fn sealed(&mut self, message: &Message) -> Result<Vec<u8>> {
        let wire = seal(&self.key, self.crypto_seq, message)?;
        self.crypto_seq = self
            .crypto_seq
            .checked_add(1)
            .context("control key expired")?;
        Ok(wire)
    }

    fn queue(&mut self, message: &Message) -> Result<()> {
        let wire = self.sealed(message)?;
        self.enet.send_reliable(&wire)
    }

    /// Best-effort delivery: late microphone audio is useless, and a retransmission would hold
    /// back input on the reliable channel.
    fn send_unsequenced(&mut self, message: &Message) -> Result<()> {
        let wire = self.sealed(message)?;
        self.enet.send_unsequenced(&wire)
    }

    /// One datagram read straight from the socket; the running loop gets them from its
    /// receive thread instead.
    #[cfg(test)]
    fn receive(
        &mut self,
        buf: &mut [u8],
        metrics: &Counters,
        report: &impl Fn(Event),
        ext: &Extensions,
    ) -> Result<()> {
        self.enet.check_disconnect()?;
        let n = match self.enet.socket.recv(buf) {
            Ok(n) => n,
            Err(e) if timed_out(&e) => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        self.handle(&buf[..n], metrics, report, ext)
    }

    /// One datagram from the host: the transport opens what authenticates under the session
    /// key and hands the messages over in order.
    fn handle(
        &mut self,
        packet: &[u8],
        metrics: &Counters,
        report: &impl Fn(Event),
        ext: &Extensions,
    ) -> Result<()> {
        let Self {
            enet,
            key,
            conversation,
            ..
        } = self;
        enet.handle(
            packet,
            metrics,
            |wire| host_message(key, wire),
            |message| conversation.dispatch(message, metrics, report, ext),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run(
        self,
        inputs: Arc<InputQueue>,
        idr: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        metrics: Arc<Counters>,
        ext: Extensions,
        wake: Arc<ControlWake>,
        wakes: Receiver<Wake>,
        report: impl Fn(Event),
    ) -> Result<()> {
        // A dedicated thread waits on the socket; the loop below owns all ENet state and wakes for
        // its datagrams and for queued input alike.
        let receiver = self.enet.socket.try_clone()?;
        receiver.set_read_timeout(Some(RECEIVE_POLL))?;
        let forward = wake.tx.clone();
        let finished = AtomicBool::new(false);
        inputs.set_notify(Box::new({
            let wake = wake.clone();
            move || wake.signal()
        }));
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .name("stream-control-rx".into())
                .spawn_scoped(scope, || {
                    let mut buf = [0u8; 1500];
                    while !finished.load(Ordering::Acquire) {
                        match receiver.recv(&mut buf) {
                            Ok(size) => {
                                if forward.send(Wake::Datagram(buf[..size].to_vec())).is_err() {
                                    break;
                                }
                            }
                            Err(error) if timed_out(&error) => {}
                            Err(error) => {
                                let _ = forward.send(Wake::Failed(error));
                                break;
                            }
                        }
                    }
                })?;
            let result = self.serve(&inputs, &idr, &stop, metrics, ext, &wake, &wakes, report);
            finished.store(true, Ordering::Release);
            result
        })
    }

    fn on_wake(
        &mut self,
        wake: Wake,
        signal: &ControlWake,
        metrics: &Counters,
        report: &impl Fn(Event),
        ext: &Extensions,
    ) -> Result<()> {
        match wake {
            Wake::Datagram(packet) => self.handle(&packet, metrics, report, ext),
            Wake::Signal => {
                signal.pending.store(false, Ordering::Release);
                Ok(())
            }
            Wake::Failed(error) => Err(error.into()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn serve(
        mut self,
        inputs: &InputQueue,
        idr: &AtomicBool,
        stop: &AtomicBool,
        metrics: Arc<Counters>,
        ext: Extensions,
        wake: &ControlWake,
        wakes: &Receiver<Wake>,
        report: impl Fn(Event),
    ) -> Result<()> {
        let mut out = Outgoing::new();
        while !stop.load(Ordering::Acquire) {
            self.enet.check_disconnect()?;
            self.enet.retry()?;
            while self.enet.window_open()
                && self.send_next(&mut out, inputs, idr, &metrics, &ext)?
            {}
            for (sequence, opus) in ext.microphone.try_iter().take(MICROPHONE_QUEUE) {
                let mut payload = Vec::with_capacity(2 + opus.len());
                payload.extend(sequence.to_le_bytes());
                payload.extend(opus);
                self.send_unsequenced(&Message {
                    kind: ext::MICROPHONE_AUDIO,
                    payload,
                })?;
            }
            if ext.mask & ext::LATENCY_PROBE != 0 {
                let samples = {
                    let frames = ext.frames.lock().expect("frame log poisoned");
                    self.conversation.probes.resolve(&frames, Instant::now())
                };
                for sample in samples {
                    metrics.latency(sample.input_to_frame_us);
                    report(Event::Latency(sample));
                }
            }
            let due = self.next_deadline(&out, idr, &ext);
            match wakes.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(first) => {
                    self.on_wake(first, wake, &metrics, &report, &ext)?;
                    // Everything else that already arrived, before sending again.
                    while let Ok(next) = wakes.try_recv() {
                        self.on_wake(next, wake, &metrics, &report, &ext)?;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => bail!("the control receive thread stopped"),
            }
        }
        // Complete already sequenced input and release controls before telling the host to pause.
        // A failed link must still let the window close promptly; the host also clears its
        // input state when it detects that the peer is gone.
        out.state.encode(Input::Reset, &mut out.encoded);
        out.commands.extend(out.encoded);
        let deadline = Instant::now() + Duration::from_millis(250);
        while (!out.commands.is_empty() || !self.enet.pending.is_empty())
            && Instant::now() < deadline
        {
            self.enet.retry()?;
            while self.enet.window_open() {
                let Some(message) = out.commands.pop_front() else {
                    break;
                };
                self.queue(&message)?;
            }
            if let Ok(next) = wakes.recv_timeout(Duration::from_millis(10)) {
                self.on_wake(next, wake, &metrics, &report, &ext)?;
            }
        }
        self.enet.disconnect()
    }

    /// Sends the most urgent thing there is to send, while the window is open: a reference
    /// invalidation, a keyframe request, the keep-alive, the network report, then input, and
    /// only with room to spare the extensions' messages. False when there is nothing left.
    fn send_next(
        &mut self,
        out: &mut Outgoing,
        inputs: &InputQueue,
        idr: &AtomicBool,
        metrics: &Counters,
        ext: &Extensions,
    ) -> Result<bool> {
        let invalidation = ext
            .invalidate
            .lock()
            .expect("invalidation slot poisoned")
            .take();
        if let Some((first, last)) = invalidation {
            self.queue(&invalidate_references(first, last))?;
            return Ok(true);
        }
        if idr.load(Ordering::Relaxed) && out.last_idr.elapsed() >= IDR_INTERVAL {
            idr.store(false, Ordering::Relaxed);
            out.last_idr = Instant::now();
            self.queue(&Message::command(0x0302))?;
            return Ok(true);
        }
        if out.alive.elapsed() >= KEEPALIVE {
            self.queue(&Message::command(0x0200))?;
            out.alive = Instant::now();
            return Ok(true);
        }
        if ext.mask & ext::ADAPTIVE_BITRATE != 0 && out.last_report.elapsed() >= REPORT_INTERVAL {
            let message = network_report(metrics, &mut out.report_base, out.last_report.elapsed());
            out.last_report = Instant::now();
            self.queue(&message)?;
            return Ok(true);
        }
        if out.commands.is_empty() {
            let Some(event) = inputs.pop() else {
                return self.send_extension(out, ext);
            };
            let pressed = matches!(
                event,
                Input::Key { down: true, .. } | Input::MouseButton { down: true, .. }
            );
            out.state.encode(event, &mut out.encoded);
            out.commands.extend(out.encoded.drain(..));
            // The probe follows its input on the ordered channel.
            if pressed
                && ext.mask & ext::LATENCY_PROBE != 0
                && let Some(id) = self.conversation.probes.start(Instant::now())
            {
                out.commands.push_back(Message {
                    kind: ext::PROBE,
                    payload: id.to_le_bytes().to_vec(),
                });
            }
        }
        if let Some(message) = out.commands.pop_front() {
            self.queue(&message)?;
        }
        Ok(true)
    }

    /// With no input waiting and room left in the window for it: who draws the pointer, a
    /// display request, or the next chunk of the clipboard. False when there is none.
    fn send_extension(&mut self, out: &mut Outgoing, ext: &Extensions) -> Result<bool> {
        if !self.enet.window_has_room(INPUT_RESERVE) {
            return Ok(false);
        }
        let cursor_mode = ext
            .cursor_mode
            .lock()
            .expect("cursor mode slot poisoned")
            .take();
        if let Some(client_draws) = cursor_mode {
            self.queue(&Message {
                kind: ext::CURSOR_MODE,
                payload: ext::cursor_mode_payload(client_draws),
            })?;
            return Ok(true);
        }
        if let Ok(id) = ext.displays.try_recv() {
            self.queue(&Message {
                kind: ext::SELECT_DISPLAY,
                payload: ext::select_display_payload(id),
            })?;
            return Ok(true);
        }
        if out.extension_messages.is_empty() {
            let text = ext
                .clipboard
                .lock()
                .expect("clipboard slot poisoned")
                .take();
            if let Some(text) = text {
                out.extension_messages
                    .extend(
                        out.chunker
                            .split(text.as_bytes())
                            .into_iter()
                            .map(|payload| Message {
                                kind: ext::CLIPBOARD_TEXT,
                                payload,
                            }),
                    );
            }
        }
        if let Some(message) = out.extension_messages.pop_front() {
            self.queue(&message)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// When the loop has to wake without a datagram or new work: the next retransmission, the
    /// keep-alive and the other periodic messages, the end of a DISCONNECT's grace.
    fn next_deadline(&self, out: &Outgoing, idr: &AtomicBool, ext: &Extensions) -> Instant {
        let now = Instant::now();
        let mut due = now + MAX_WAIT;
        if let Some(at) = self.enet.next_retry() {
            due = due.min(at);
        }
        due = due.min(out.alive + KEEPALIVE);
        if ext.mask & ext::ADAPTIVE_BITRATE != 0 {
            due = due.min(out.last_report + REPORT_INTERVAL);
        }
        if idr.load(Ordering::Relaxed) {
            due = due.min(out.last_idr + IDR_INTERVAL);
        }
        if let Some(since) = self.enet.disconnect_hint {
            due = due.min(since + DISCONNECT_GRACE);
        }
        if ext.mask & ext::LATENCY_PROBE != 0 && self.conversation.probes.waiting() {
            due = due.min(now + PROBE_POLL);
        }
        due
    }
}
