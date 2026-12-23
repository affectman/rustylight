//! The decoding thread. It owns the native decoder for its whole life: on Windows it opens it,
//! so the COM apartment, the Media Foundation transform and the swap chain stay on one thread and
//! the window's thread only pumps messages; on Linux the GL context is current there. Every queued frame is decoded in order; the newest
//! picture is shown when the display has room for it, so a stream faster than the screen never
//! builds a backlog and the player's loop never waits for the GPU.
use super::fault::{Fault, FrameFaults, Health, KEYFRAME_RETRY};
use rustylight_app::{DecoderReport, VideoCodec};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// The native decoder as its thread drives it.
pub(super) trait Backend: 'static {
    fn decode(&mut self, frame: &[u8]) -> i32;
    fn classify(&self, status: i32) -> Fault;
    /// Called after a frame or session fault, before the worker waits for a keyframe.
    fn recover(&mut self, fault: Fault);
    /// Shows the newest decoded picture if the display can take it now: how many were shown.
    fn present(&mut self) -> Result<u32, i32> {
        Ok(0)
    }
    /// HDR10 static metadata (`HdrMetadata::static_info_fields`), or none.
    fn hdr_metadata(&mut self, _fields: Option<&[u16; 12]>) -> i32 {
        0
    }
    /// The metrics panel and notices drawn over the picture (empty hides them).
    fn overlay(&mut self, _text: &str) -> i32 {
        0
    }
    /// Pictures decoded but replaced by a newer one before they could be shown.
    fn replaced(&self) -> u64 {
        0
    }
    /// Sleeps until `wake` fires, the display can take a pending picture, or `timeout` passes.
    fn wait(&mut self, wake: &Wake, timeout: Duration) {
        wake.wait(timeout);
    }
}

/// The player's signal to the decoding thread: a frame was queued or the session ends.
#[cfg(windows)]
pub(super) struct Wake(windows_sys::Win32::Foundation::HANDLE);

// SAFETY: An event handle may be signalled and waited on from any thread.
#[cfg(windows)]
unsafe impl Send for Wake {}
// SAFETY: As above; SetEvent and WaitForSingleObject are thread-safe.
#[cfg(windows)]
unsafe impl Sync for Wake {}

#[cfg(windows)]
impl Wake {
    fn new() -> std::io::Result<Self> {
        // SAFETY: An unnamed auto-reset event without security attributes.
        let handle = unsafe {
            windows_sys::Win32::System::Threading::CreateEventW(
                std::ptr::null(),
                0,
                0,
                std::ptr::null(),
            )
        };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self(handle))
    }

    pub(super) fn wake(&self) {
        // SAFETY: The handle is a live event owned by this value.
        unsafe { windows_sys::Win32::System::Threading::SetEvent(self.0) };
    }

    pub(super) fn wait(&self, timeout: Duration) {
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: The handle is a live event owned by this value.
        unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(self.0, ms) };
    }

    pub(super) fn handle(&self) -> *mut std::ffi::c_void {
        self.0
    }
}

#[cfg(windows)]
impl Drop for Wake {
    fn drop(&mut self) {
        // SAFETY: The event is closed once, after every user of it is gone.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(not(windows))]
#[derive(Default)]
pub(super) struct Wake {
    signalled: Mutex<bool>,
    ready: std::sync::Condvar,
}

#[cfg(not(windows))]
impl Wake {
    fn new() -> std::io::Result<Self> {
        Ok(Self::default())
    }

    pub(super) fn wake(&self) {
        *self.signalled.lock().expect("decoder signal poisoned") = true;
        self.ready.notify_one();
    }

    pub(super) fn wait(&self, timeout: Duration) {
        let signalled = self.signalled.lock().expect("decoder signal poisoned");
        let (mut signalled, _) = self
            .ready
            .wait_timeout_while(signalled, timeout, |signalled| !*signalled)
            .expect("decoder signal poisoned");
        *signalled = false;
    }
}

type Frame = (Instant, Vec<u8>);

#[derive(Default)]
struct DecoderInput {
    awaiting_key: bool,
    next_request: Option<Instant>,
    drops: u64,
}

impl DecoderInput {
    /// Queues a frame for the worker. On overflow it drops frames until a keyframe and returns
    /// true when a keyframe should be requested (again). A keyframe that arrives while the queue
    /// is still full replaces what is queued: nothing before it is needed any more.
    fn send(
        &mut self,
        queue: &Mutex<VecDeque<Frame>>,
        capacity: usize,
        codec: VideoCodec,
        frame: Vec<u8>,
        now: Instant,
    ) -> bool {
        let key = codec.is_random_access(&frame);
        if !self.awaiting_key || key {
            let mut queue = queue.lock().expect("decoder queue poisoned");
            if queue.len() >= capacity && key {
                self.drops += queue.len() as u64;
                queue.clear();
            }
            if queue.len() < capacity {
                queue.push_back((now, frame));
                self.awaiting_key = false;
                self.next_request = None;
                return false;
            }
            self.awaiting_key = true;
        }
        self.drops += 1;
        let request = self.next_request.is_none_or(|deadline| now >= deadline);
        if request {
            self.next_request = Some(now + KEYFRAME_RETRY);
        }
        request
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct WorkStats {
    pub(super) time: Duration,
    pub(super) waiting: Duration,
    pub(super) samples: u64,
    /// Pictures the worker presented (Windows, Linux); the macOS renderer counts its own.
    pub(super) shown: u64,
    pub(super) replaced: u64,
}

struct Shared {
    stopping: AtomicBool,
    /// A device fault: the decoder has to be opened again.
    error: AtomicI32,
    /// Frame and session faults since the player last asked.
    faults: AtomicU32,
    /// The worker drops frames until the next keyframe.
    waiting_for_key: AtomicBool,
    /// Frames the worker dropped while waiting for a keyframe.
    skipped: AtomicU32,
    shown: AtomicU64,
    replaced: AtomicU64,
    /// Frames and bytes handed to the worker since the player last took the counts.
    received: AtomicU64,
    received_bytes: AtomicU64,
    stats: Mutex<WorkStats>,
    queue: Mutex<VecDeque<Frame>>,
    /// New HDR10 metadata for the worker to apply (outer `Some`: changed).
    hdr: Mutex<Option<Option<[u16; 12]>>>,
    /// New text for the panel over the picture (`Some`: changed).
    overlay: Mutex<Option<String>>,
    /// Where every decoded or dropped frame is told to the stream, for the host.
    report: OnceLock<DecoderReport>,
    wake: Wake,
}

/// How long the idle worker sleeps before it looks at the stop flag again.
const IDLE: Duration = Duration::from_millis(100);

fn run(backend: &mut impl Backend, codec: VideoCodec, state: &Shared) {
    loop {
        if state.stopping.load(Ordering::Acquire) {
            return;
        }
        if let Some(fields) = state.hdr.lock().expect("decoder HDR poisoned").take() {
            let status = backend.hdr_metadata(fields.as_ref());
            if status != 0 {
                eprintln!("HDR10 metadata not applied (0x{status:08x})");
            }
        }
        if let Some(text) = state
            .overlay
            .lock()
            .expect("decoder overlay poisoned")
            .take()
        {
            let status = backend.overlay(&text);
            if status < 0 {
                eprintln!("Metrics panel not drawn (0x{status:08x})");
            }
        }
        let frames = std::mem::take(&mut *state.queue.lock().expect("decoder queue poisoned"));
        let report = state.report.get();
        for (queued, frame) in frames {
            if state.stopping.load(Ordering::Acquire) {
                return;
            }
            if state.waiting_for_key.load(Ordering::Acquire) {
                if !codec.is_random_access(&frame) {
                    state.skipped.fetch_add(1, Ordering::Relaxed);
                    report.inspect(|report| report.dropped(1));
                    continue;
                }
                state.waiting_for_key.store(false, Ordering::Release);
            }
            let start = Instant::now();
            let status = backend.decode(&frame);
            if status != 0 {
                report.inspect(|report| report.dropped(1));
                if !fault(backend, state, status) {
                    return;
                }
                continue;
            }
            let elapsed = start.elapsed();
            if let Some(report) = report {
                report.decoded(1);
                report.decode_time(elapsed);
            }
            let mut stats = state.stats.lock().expect("decoder stats poisoned");
            stats.time += elapsed;
            stats.waiting += start.saturating_duration_since(queued);
            stats.samples += 1;
        }
        match backend.present() {
            Ok(shown) => {
                state.shown.fetch_add(u64::from(shown), Ordering::Relaxed);
            }
            Err(status) => {
                if !fault(backend, state, status) {
                    return;
                }
            }
        }
        let replaced = backend.replaced();
        let before = state.replaced.swap(replaced, Ordering::Relaxed);
        report.inspect(|report| report.dropped(replaced.saturating_sub(before)));
        backend.wait(&state.wake, IDLE);
    }
}

/// Handles a failed decode or present. False when the device is gone and the worker stops.
fn fault(backend: &mut impl Backend, state: &Shared, status: i32) -> bool {
    match backend.classify(status) {
        Fault::Device => {
            state.error.store(status, Ordering::Release);
            false
        }
        fault => {
            backend.recover(fault);
            state.waiting_for_key.store(true, Ordering::Release);
            state.faults.fetch_add(1, Ordering::AcqRel);
            true
        }
    }
}

pub(super) struct Worker {
    codec: VideoCodec,
    capacity: usize,
    task: Option<JoinHandle<()>>,
    shared: Arc<Shared>,
    input: DecoderInput,
    faults: FrameFaults,
    next_keyframe_request: Option<Instant>,
    /// Called while the player's thread waits for the worker; on Windows it handles messages
    /// DXGI sends to the window, which would otherwise deadlock the swap chain calls.
    idle: fn(),
}

impl Worker {
    /// Starts the worker and opens the decoder on it with `open`. Returns the open error.
    pub(super) fn spawn<B: Backend>(
        codec: VideoCodec,
        capacity: usize,
        open: impl FnOnce() -> Result<B, i32> + Send + 'static,
        idle: fn(),
    ) -> Result<Self, OpenError> {
        let shared = Arc::new(Shared {
            stopping: AtomicBool::new(false),
            error: AtomicI32::new(0),
            faults: AtomicU32::new(0),
            waiting_for_key: AtomicBool::new(false),
            skipped: AtomicU32::new(0),
            shown: AtomicU64::new(0),
            replaced: AtomicU64::new(0),
            received: AtomicU64::new(0),
            received_bytes: AtomicU64::new(0),
            stats: Mutex::default(),
            queue: Mutex::default(),
            hdr: Mutex::new(None),
            overlay: Mutex::new(None),
            report: OnceLock::new(),
            wake: Wake::new().map_err(OpenError::Thread)?,
        });
        let state = shared.clone();
        let (opened, result) = mpsc::sync_channel(1);
        let task = thread::Builder::new()
            .name("video-decode".into())
            .spawn(move || {
                rustylight_app::raise_current_thread();
                let mut backend = match open() {
                    Ok(backend) => {
                        let _ = opened.send(Ok(()));
                        backend
                    }
                    Err(status) => {
                        let _ = opened.send(Err(status));
                        return;
                    }
                };
                run(&mut backend, codec, &state);
            })
            .map_err(OpenError::Thread)?;
        let opened = loop {
            match result.recv_timeout(Duration::from_millis(2)) {
                Ok(opened) => break opened,
                Err(mpsc::RecvTimeoutError::Timeout) => idle(),
                Err(mpsc::RecvTimeoutError::Disconnected) => break Err(i32::MIN),
            }
        };
        let worker = Self {
            codec,
            capacity,
            task: Some(task),
            shared,
            input: DecoderInput::default(),
            faults: FrameFaults::default(),
            next_keyframe_request: None,
            idle,
        };
        match opened {
            Ok(()) => Ok(worker),
            Err(status) => Err(OpenError::Decoder(status)),
        }
    }

    pub(super) fn push(&mut self, frame: Vec<u8>) -> Health {
        let now = Instant::now();
        if self.task.as_ref().is_some_and(JoinHandle::is_finished) {
            return self.health(now);
        }
        self.shared.received.fetch_add(1, Ordering::Relaxed);
        self.shared
            .received_bytes
            .fetch_add(frame.len() as u64, Ordering::Relaxed);
        let request = self
            .input
            .send(&self.shared.queue, self.capacity, self.codec, frame, now);
        self.shared.wake.wake();
        if request {
            Health::RequestIdr
        } else {
            Health::Ok
        }
    }

    /// Takes frames on the stream's receiving thread ([`rustylight_app::Stream::set_video_sink`]):
    /// they reach the worker even while the player's thread is busy, for example in the modal
    /// loop of a window being dragged. False when the queue is full; the stream then waits for
    /// a keyframe and asks the host for one.
    pub(super) fn sink(&self) -> impl Fn(Vec<u8>) -> bool + Send + Sync + 'static {
        let shared = self.shared.clone();
        let capacity = self.capacity;
        move |frame| {
            let bytes = frame.len() as u64;
            {
                let mut queue = shared.queue.lock().expect("decoder queue poisoned");
                if queue.len() >= capacity || shared.stopping.load(Ordering::Acquire) {
                    return false;
                }
                queue.push_back((Instant::now(), frame));
            }
            shared.received.fetch_add(1, Ordering::Relaxed);
            shared.received_bytes.fetch_add(bytes, Ordering::Relaxed);
            shared.wake.wake();
            true
        }
    }

    /// Tells the stream what the decoder does from now on: decoded and dropped frames and the
    /// time each decode took.
    pub(super) fn report_to(&self, report: DecoderReport) {
        let _ = self.shared.report.set(report);
    }

    /// Frames and bytes received since the last call.
    pub(super) fn take_received(&self) -> (u64, u64) {
        (
            self.shared.received.swap(0, Ordering::Relaxed),
            self.shared.received_bytes.swap(0, Ordering::Relaxed),
        )
    }

    /// HDR10 metadata for the worker to apply before the next picture. On macOS the Metal layer
    /// takes it directly from the player's thread.
    #[cfg(windows)]
    pub(super) fn set_hdr_metadata(&self, fields: Option<[u16; 12]>) {
        *self.shared.hdr.lock().expect("decoder HDR poisoned") = Some(fields);
        self.shared.wake.wake();
    }

    /// Text for the panel the decoder draws over the picture; the worker applies it before the
    /// next picture, or shows the last one again with it when no frame comes.
    #[cfg(not(target_os = "macos"))]
    pub(super) fn set_overlay(&self, text: String) {
        *self
            .shared
            .overlay
            .lock()
            .expect("decoder overlay poisoned") = Some(text);
        self.shared.wake.wake();
    }

    /// Faults the worker reported since the last call, as one decision for the player.
    pub(super) fn health(&mut self, now: Instant) -> Health {
        let error = self.shared.error.load(Ordering::Acquire);
        if error != 0 {
            return Health::Reopen(format!("Ошибка видеодекодера (0x{error:08x})"));
        }
        if self.task.as_ref().is_some_and(JoinHandle::is_finished) {
            return Health::Reopen("Видеодекодер остановлен".into());
        }
        let faults = self.shared.faults.swap(0, Ordering::AcqRel);
        if faults > 0 {
            if (0..faults).any(|_| self.faults.record(now)) {
                return Health::Reopen("Видеодекодер не справляется с потоком".into());
            }
            self.next_keyframe_request = Some(now + KEYFRAME_RETRY);
            return Health::RequestIdr;
        }
        if self.shared.waiting_for_key.load(Ordering::Acquire) {
            if self.next_keyframe_request.is_none_or(|at| now >= at) {
                self.next_keyframe_request = Some(now + KEYFRAME_RETRY);
                return Health::RequestIdr;
            }
        } else {
            self.next_keyframe_request = None;
        }
        Health::Ok
    }

    pub(super) fn stats(&self) -> (WorkStats, u64) {
        let mut stats = *self.shared.stats.lock().expect("decoder stats poisoned");
        stats.shown = self.shared.shown.load(Ordering::Relaxed);
        stats.replaced = self.shared.replaced.load(Ordering::Relaxed);
        (
            stats,
            self.input.drops + u64::from(self.shared.skipped.load(Ordering::Relaxed)),
        )
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::Release);
        self.shared.wake.wake();
        if let Some(task) = self.task.take() {
            while !task.is_finished() {
                (self.idle)();
                thread::sleep(Duration::from_millis(1));
            }
            if task.join().is_err() {
                eprintln!("Сбой при завершении видеодекодера");
            }
        }
    }
}

#[derive(Debug)]
pub(super) enum OpenError {
    Thread(std::io::Error),
    /// The native status of the failed open.
    Decoder(i32),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_waits_for_a_keyframe_and_retries_the_request_if_it_does_not_arrive() {
        let queue = Mutex::new(VecDeque::new());
        let mut input = DecoderInput::default();
        let delta = [0, 0, 1, 0x41];
        let key = [0, 0, 1, 0x65];
        let now = Instant::now();
        let pop = || queue.lock().unwrap().pop_front().map(|(_, frame)| frame);
        assert!(!input.send(&queue, 1, VideoCodec::H264, delta.to_vec(), now));
        assert!(input.send(&queue, 1, VideoCodec::H264, delta.to_vec(), now));
        assert_eq!(pop().unwrap(), delta);
        assert!(!input.send(&queue, 1, VideoCodec::H264, delta.to_vec(), now));
        assert!(input.send(
            &queue,
            1,
            VideoCodec::H264,
            delta.to_vec(),
            now + Duration::from_secs(1)
        ));
        assert!(pop().is_none());
        assert!(!input.send(&queue, 1, VideoCodec::H264, key.to_vec(), now));
        assert_eq!(pop().unwrap(), key);
        assert!(!input.send(&queue, 1, VideoCodec::H264, delta.to_vec(), now));
        assert_eq!(pop().unwrap(), delta);
        assert_eq!(input.drops, 3);
    }

    #[test]
    fn a_keyframe_replaces_a_full_queue() {
        let queue = Mutex::new(VecDeque::new());
        let mut input = DecoderInput::default();
        let now = Instant::now();
        for _ in 0..2 {
            assert!(!input.send(&queue, 2, VideoCodec::H264, vec![0, 0, 1, 0x41], now));
        }
        assert!(input.send(&queue, 2, VideoCodec::H264, vec![0, 0, 1, 0x41], now));
        assert!(!input.send(&queue, 2, VideoCodec::H264, vec![0, 0, 1, 0x65], now));
        let queued: Vec<_> = queue.lock().unwrap().drain(..).map(|(_, f)| f).collect();
        assert_eq!(queued, [vec![0, 0, 1, 0x65]]);
        assert_eq!(input.drops, 3);
    }

    /// Decodes on the worker; frames whose sixth byte names a status fail with it. Presents the
    /// newest picture once per pass and counts what was replaced.
    struct Scripted {
        caller: thread::ThreadId,
        seen: mpsc::Sender<(u8, Option<Fault>)>,
        pending: Option<u8>,
        replaced: u64,
        shown: mpsc::Sender<u8>,
    }

    impl Backend for Scripted {
        fn decode(&mut self, frame: &[u8]) -> i32 {
            assert_ne!(thread::current().id(), self.caller);
            self.seen.send((frame[4], None)).unwrap();
            match frame[5] {
                0 => {
                    if self.pending.replace(frame[4]).is_some() {
                        self.replaced += 1;
                    }
                    0
                }
                status => -i32::from(status),
            }
        }
        fn classify(&self, status: i32) -> Fault {
            Fault::from_class(-status - 1)
        }
        fn recover(&mut self, fault: Fault) {
            self.pending = None;
            self.seen.send((0, Some(fault))).unwrap();
        }
        fn present(&mut self) -> Result<u32, i32> {
            Ok(match self.pending.take() {
                Some(id) => {
                    self.shown.send(id).unwrap();
                    1
                }
                None => 0,
            })
        }
        fn replaced(&self) -> u64 {
            self.replaced
        }
    }

    /// An H.264 access unit: IDR or not, an id and the status the scripted decoder returns.
    fn unit(key: bool, id: u8, status: u8) -> Vec<u8> {
        vec![0, 0, 1, if key { 0x65 } else { 0x41 }, id, status]
    }

    fn next<T>(seen: &mpsc::Receiver<T>) -> T {
        seen.recv_timeout(Duration::from_secs(5))
            .expect("the worker answers")
    }

    fn settle(worker: &Worker) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while worker.shared.faults.load(Ordering::Acquire) == 0
            && worker.shared.error.load(Ordering::Acquire) == 0
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(5));
        }
    }

    type Seen = mpsc::Receiver<(u8, Option<Fault>)>;

    fn scripted(codec: VideoCodec) -> (Worker, Seen, mpsc::Receiver<u8>) {
        let (tx, seen) = mpsc::channel();
        let (shown_tx, shown) = mpsc::channel();
        let caller = thread::current().id();
        let worker = Worker::spawn(
            codec,
            8,
            move || {
                Ok(Scripted {
                    caller,
                    seen: tx,
                    pending: None,
                    replaced: 0,
                    shown: shown_tx,
                })
            },
            || {},
        )
        .unwrap();
        (worker, seen, shown)
    }

    #[test]
    fn a_bad_frame_costs_a_keyframe_and_decoding_goes_on() {
        let (mut worker, seen, shown) = scripted(VideoCodec::H264);
        assert_eq!(worker.push(unit(true, 1, 0)), Health::Ok);
        assert_eq!(next(&seen), (1, None));
        assert_eq!(next(&shown), 1);
        // Status 1 → class 0: a frame fault.
        worker.push(unit(false, 2, 1));
        assert_eq!(next(&seen), (2, None));
        assert_eq!(next(&seen), (0, Some(Fault::Frame)));
        settle(&worker);
        assert_eq!(worker.health(Instant::now()), Health::RequestIdr);
        // Frames before the next keyframe never reach the decoder.
        worker.push(unit(false, 3, 0));
        worker.push(unit(true, 4, 0));
        assert_eq!(next(&seen), (4, None));
        worker.push(unit(false, 5, 0));
        assert_eq!(next(&seen), (5, None));
        // The worker counts a sample after decode returns, a moment after the scripted
        // decoder reported the frame.
        let deadline = Instant::now() + Duration::from_secs(5);
        while worker.stats().0.samples < 3 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(worker.stats().0.samples, 3);
    }

    #[test]
    fn a_burst_is_decoded_in_full_and_only_the_newest_picture_is_shown() {
        let (mut worker, seen, shown) = scripted(VideoCodec::H264);
        // Queued before the worker can wake up: all three in one pass.
        {
            let mut queue = worker.shared.queue.lock().unwrap();
            let now = Instant::now();
            queue.push_back((now, unit(true, 1, 0)));
            queue.push_back((now, unit(false, 2, 0)));
            queue.push_back((now, unit(false, 3, 0)));
        }
        worker.shared.wake.wake();
        for id in 1..=3 {
            assert_eq!(next(&seen), (id, None));
        }
        assert_eq!(next(&shown), 3);
        let deadline = Instant::now() + Duration::from_secs(5);
        while worker.stats().0.replaced < 2 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        let (stats, _) = worker.stats();
        assert_eq!((stats.samples, stats.shown, stats.replaced), (3, 1, 2));
        // Nothing else was shown.
        assert!(shown.recv_timeout(Duration::from_millis(50)).is_err());
        worker.push(unit(false, 4, 0));
        assert_eq!(next(&shown), 4);
    }

    #[test]
    fn the_sink_feeds_the_worker_from_another_thread_and_refuses_when_full() {
        let (worker, seen, shown) = scripted(VideoCodec::H264);
        let sink = worker.sink();
        let feeder = std::thread::spawn(move || {
            assert!(sink(unit(true, 1, 0)));
            assert!(sink(unit(false, 2, 0)));
        });
        feeder.join().unwrap();
        assert_eq!(next(&seen), (1, None));
        assert_eq!(next(&seen), (2, None));
        // Shown together or one by one, the last picture shown is the newest.
        while next(&shown) != 2 {}
        assert_eq!(worker.take_received(), (2, 12));
        assert_eq!(worker.take_received(), (0, 0));
    }

    /// Decodes nothing until the gate opens, so the queue fills.
    struct Gated(mpsc::Receiver<()>);

    impl Backend for Gated {
        fn decode(&mut self, _: &[u8]) -> i32 {
            let _ = self.0.recv_timeout(Duration::from_secs(5));
            0
        }
        fn classify(&self, _: i32) -> Fault {
            Fault::Frame
        }
        fn recover(&mut self, _: Fault) {}
    }

    #[test]
    fn a_full_sink_refuses_instead_of_growing() {
        let (gate, gated) = mpsc::channel();
        let worker = Worker::spawn(VideoCodec::H264, 8, move || Ok(Gated(gated)), || {}).unwrap();
        let sink = worker.sink();
        // The first frame takes the worker into the gated decode.
        assert!(sink(unit(true, 1, 0)));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !worker.shared.queue.lock().unwrap().is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        for id in 2..10 {
            assert!(sink(unit(false, id, 0)), "frame {id} fits");
        }
        assert!(
            !sink(unit(false, 10, 0)),
            "the ninth waiting frame does not"
        );
        for _ in 0..10 {
            let _ = gate.send(());
        }
    }

    #[test]
    fn a_device_fault_asks_for_a_new_decoder() {
        let (mut worker, seen, _shown) = scripted(VideoCodec::Hevc);
        // Status 3 → class 2: the device is gone.
        worker.push(vec![0, 0, 1, 0x26, 9, 3]);
        assert_eq!(next(&seen), (9, None));
        settle(&worker);
        assert!(
            matches!(worker.health(Instant::now()), Health::Reopen(reason) if reason.contains("fffffffd"))
        );
    }

    #[test]
    fn repeated_faults_escalate_to_a_reopen() {
        let (mut worker, seen, _shown) = scripted(VideoCodec::H264);
        let now = Instant::now();
        let mut decision = Health::Ok;
        for id in 0..9 {
            worker.push(unit(true, id, 1));
            assert_eq!(next(&seen), (id, None));
            assert_eq!(next(&seen), (0, Some(Fault::Frame)));
            settle(&worker);
            decision = worker.health(now);
            if decision != Health::RequestIdr {
                break;
            }
        }
        assert!(matches!(decision, Health::Reopen(_)), "{decision:?}");
    }

    #[test]
    fn a_failed_open_is_reported_and_the_worker_ends() {
        let result = Worker::spawn::<Scripted>(VideoCodec::H264, 2, || Err(-7), || {});
        assert!(matches!(result, Err(OpenError::Decoder(-7))));
    }

    #[test]
    fn the_open_runs_on_the_worker_and_the_caller_keeps_idling_meanwhile() {
        use std::sync::atomic::AtomicUsize;
        static IDLES: AtomicUsize = AtomicUsize::new(0);
        let caller = thread::current().id();
        let (tx, _seen) = mpsc::channel();
        let (shown_tx, _shown) = mpsc::channel();
        let worker = Worker::spawn(
            VideoCodec::H264,
            2,
            move || {
                assert_ne!(thread::current().id(), caller);
                thread::sleep(Duration::from_millis(30));
                Ok(Scripted {
                    caller,
                    seen: tx,
                    pending: None,
                    replaced: 0,
                    shown: shown_tx,
                })
            },
            || {
                IDLES.fetch_add(1, Ordering::Relaxed);
                thread::sleep(Duration::from_millis(1));
            },
        )
        .unwrap();
        assert!(IDLES.load(Ordering::Relaxed) > 0);
        drop(worker);
    }
}
