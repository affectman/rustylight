use std::{
    collections::{HashMap, VecDeque},
    ffi::{CStr, CString, c_void},
    ptr::{self, NonNull},
    sync::{
        Arc, Condvar, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use jni::{
    Env, EnvUnowned, JValue, jni_sig, jni_str,
    objects::{JByteArray, JIntArray, JObject, JObjectArray, JString},
    refs::Global,
    sys::{jboolean, jint, jlong, jstring},
};
use ndk_sys::*;

use crate::{backlog::Backlog, boundary, wake::JavaWake, with_client};

mod audio;
use audio::Speaker;

#[derive(Debug)]
pub(crate) struct NativeFailure(anyhow::Error);

impl std::fmt::Display for NativeFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{:#}", self.0)
    }
}

impl std::error::Error for NativeFailure {}

pub(crate) fn native_result<T>(result: Result<T>) -> Result<T> {
    result.map_err(|error| NativeFailure(error).into())
}

fn native_boundary<'local, T>(
    env: &mut EnvUnowned<'local>,
    fallback: T,
    f: impl FnOnce(&mut Env<'local>) -> Result<T>,
) -> T {
    boundary(env, fallback, |env| native_result(f(env)))
}

struct Profile {
    width: i32,
    height: i32,
    fps: i32,
    packing: i32,
    pacing: Pacing,
    /// Index into [`VENDOR_LOW_LATENCY`], chosen in Kotlin from the decoder's name.
    vendor: usize,
}

/// Vendor switches for low-latency decoding, in the order of `VENDOR_LOW_LATENCY` in
/// `VideoCapabilities.kt`.
const VENDOR_LOW_LATENCY: [&[(&CStr, i32)]; 7] = [
    &[],
    &[(c"vendor.qti-ext-dec-low-latency.enable", 1)],
    &[(c"vendor.mtk-codec2.low-latency-mode", 1)],
    &[(c"vendor.mtk.vdec.lowlatency", 1)],
    &[(c"vendor.low-latency.enable", 1)],
    &[(c"vendor.rtc-ext-dec-low-latency.enable", 1)],
    &[
        (
            c"vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-req",
            1,
        ),
        (
            c"vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-rdy",
            -1,
        ),
    ],
];

/// A decoder that rejects a vendor key fails `configure`: attempt 0 has everything, 1 only the
/// standard keys, 2 none (as the Java path).
const CONFIGURE_ATTEMPTS: u8 = 3;

/// Smallest input buffer, as on the Java path: a keyframe at a high bitrate exceeds w×h.
const MIN_INPUT_SIZE: i32 = 2 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq)]
enum Pacing {
    Latest,
    Balanced,
    All,
}

impl Profile {
    fn parse([width, height, fps, packing, pacing, vendor]: [i32; 6]) -> Result<Self> {
        ensure!(
            (64..=8192).contains(&width) && (64..=4320).contains(&height),
            "Invalid native dimensions"
        );
        ensure!((1..=360).contains(&fps), "Invalid native frame rate");
        Ok(Self {
            width,
            height,
            fps,
            packing,
            pacing: match pacing {
                0 => Pacing::Latest,
                1 => Pacing::Balanced,
                2 | 3 => Pacing::All,
                _ => anyhow::bail!("Invalid native frame pacing"),
            },
            // An unknown set (a newer Kotlin table) is simply not used.
            vendor: usize::try_from(vendor)
                .ok()
                .filter(|&index| index < VENDOR_LOW_LATENCY.len())
                .unwrap_or(0),
        })
    }

    fn hdr(&self) -> bool {
        self.packing & 1 != 0
    }
}

struct Surface(NonNull<ANativeWindow>);

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: This is the acquired reference returned by ANativeWindow_fromSurface.
        unsafe { ANativeWindow_release(self.0.as_ptr()) };
    }
}

#[derive(Default)]
struct Queues {
    input: VecDeque<i32>,
    error: Option<i32>,
}

struct Callbacks {
    wake: JavaWake,
    queues: Mutex<Queues>,
    choreographer_active: AtomicBool,
    vsync: AtomicI64,
    rendered: AtomicU64,
    output: Mutex<Output>,
    /// Wakes the render thread: a decoded frame, a vsync, or the decoder closing.
    output_ready: Condvar,
    /// Where shown and dropped frames are told to the stream, for the host.
    report: OnceLock<rustylight_app::DecoderReport>,
    /// The output format the decoder announced, as the system prints it: the session report
    /// keeps it, since a decoder that shows a part of its frames may say so here.
    format: Mutex<Option<String>>,
    /// Counts decoder starts and output formats: the session report writes a line for each.
    decoder_changes: AtomicU64,
}

#[derive(Clone, Copy)]
struct CodecPtr(NonNull<AMediaCodec>);
// SAFETY: AMediaCodec calls are thread-safe; the render thread that holds the pointer ends
// before the decoder that owns the codec stops it (see `Decoder::drop`).
unsafe impl Send for CodecPtr {}

/// Decoded frames go to the screen from a render thread of the decoder's own, not from the
/// session executor: the codec callback only queues the buffer index. The callback must not
/// release the buffer itself: on Android 16 (Codec2) that call waits for the codec looper,
/// which waits for the callback, and the stream stops after one frame.
struct Output {
    pacing: Pacing,
    fps: i32,
    /// Indices the codec handed over, oldest first.
    arrived: VecDeque<i32>,
    /// Latest and balanced pacing: the newest frame, shown now or at the next vsync.
    pending: Option<i32>,
    last_vsync: i64,
    submitted: u64,
    drops: u64,
    /// Pacing that shows every frame: how many frames waited for the decoder behind a pause
    /// of the network and are still to be made up for. The screen takes a frame a refresh, so
    /// showing them all would keep every later frame that much behind; as many decoded frames
    /// are released unseen instead.
    late: u32,
    /// The decoder is closing: the render thread ends.
    stop: bool,
}

impl Output {
    fn new(pacing: Pacing, fps: i32) -> Self {
        Self {
            pacing,
            fps,
            arrived: VecDeque::new(),
            pending: None,
            last_vsync: 0,
            submitted: 0,
            drops: 0,
            late: 0,
            stop: false,
        }
    }

    /// What to release now: (index, None to drop | Some(0) as soon as possible | Some(time)).
    fn due(&mut self, vsync: i64, out: &mut Vec<(i32, Option<i64>)>) {
        while let Some(index) = self.arrived.pop_front() {
            if self.pacing == Pacing::All {
                if self.late > 0 {
                    self.late -= 1;
                    self.drops += 1;
                    out.push((index, None));
                } else {
                    self.submitted += 1;
                    out.push((index, Some(0)));
                }
            } else if let Some(previous) = self.pending.replace(index) {
                self.drops += 1;
                out.push((previous, None));
            }
        }
        let Some(index) = self.pending else { return };
        let at = match self.pacing {
            Pacing::All => return,
            // A timestamp lets SurfaceFlinger drop a frame a newer one has overtaken.
            Pacing::Latest => monotonic_ns().unwrap_or(0),
            Pacing::Balanced => {
                if vsync <= 0
                    || (self.last_vsync != 0
                        && vsync - self.last_vsync < 800_000_000 / i64::from(self.fps))
                {
                    return;
                }
                self.last_vsync = vsync;
                vsync
            }
        };
        self.pending = None;
        self.submitted += 1;
        out.push((index, Some(at)));
    }
}

fn release(codec: CodecPtr, index: i32, at: Option<i64>) -> Result<(), i32> {
    let Ok(index) = usize::try_from(index) else {
        return Ok(());
    };
    // SAFETY: The output callback handed this index over; the codec is alive while the render
    // thread runs.
    let status = unsafe {
        match at {
            None => AMediaCodec_releaseOutputBuffer(codec.0.as_ptr(), index, false),
            Some(at) => AMediaCodec_releaseOutputBufferAtTime(codec.0.as_ptr(), index, at),
        }
    };
    if status == media_status_t::AMEDIA_OK {
        Ok(())
    } else {
        Err(status.0)
    }
}

/// The render thread: releases decoded frames as `Output::due` says, never holding the lock
/// during a codec call.
fn render(callbacks: Arc<Callbacks>, codec: CodecPtr) {
    rustylight_app::raise_current_thread();
    let mut work = Vec::new();
    let mut output = locked(&callbacks.output);
    loop {
        if output.stop {
            return;
        }
        let (submitted, drops) = (output.submitted, output.drops);
        output.due(callbacks.vsync.load(Ordering::Relaxed), &mut work);
        if let Some(report) = callbacks.report.get() {
            report.decoded(output.submitted - submitted);
            report.dropped(output.drops - drops);
        }
        if work.is_empty() {
            output = callbacks
                .output_ready
                .wait(output)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            continue;
        }
        drop(output);
        for (index, at) in work.drain(..) {
            if let Err(error) = release(codec, index, at) {
                callbacks.failed(error);
            }
        }
        output = locked(&callbacks.output);
    }
}

impl Callbacks {
    fn failed(&self, error: i32) {
        if let Ok(mut queues) = self.queues.lock() {
            queues.error.get_or_insert(error);
        }
        self.wake.signal();
    }
}

// NDK handles carry an opaque integer, not a pointer into a Rust object. A callback
// already running during codec shutdown owns its Arc or sees that registration is gone.
static CODEC_CALLBACKS: OnceLock<Mutex<HashMap<usize, Weak<Callbacks>>>> = OnceLock::new();
static NEXT_CALLBACK_ID: AtomicUsize = AtomicUsize::new(1);

fn codec_callbacks() -> &'static Mutex<HashMap<usize, Weak<Callbacks>>> {
    CODEC_CALLBACKS.get_or_init(Mutex::default)
}

fn callback(data: *mut c_void) -> Option<Arc<Callbacks>> {
    codec_callbacks()
        .lock()
        .ok()?
        .get(&(data as usize))?
        .upgrade()
}

struct Registration(usize);

impl Registration {
    fn new(callback: &Arc<Callbacks>) -> Result<Self> {
        let id = NEXT_CALLBACK_ID.fetch_add(1, Ordering::Relaxed);
        let mut callbacks = codec_callbacks()
            .lock()
            .map_err(|_| anyhow::anyhow!("Decoder callback registry poisoned"))?;
        ensure!(
            id != 0 && !callbacks.contains_key(&id),
            "Decoder callback registry exhausted"
        );
        callbacks.insert(id, Arc::downgrade(callback));
        Ok(Self(id))
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Ok(mut callbacks) = codec_callbacks().lock() {
            callbacks.remove(&self.0);
        }
    }
}

unsafe extern "C" fn on_input(_: *mut AMediaCodec, data: *mut c_void, index: i32) {
    let Some(callbacks) = callback(data) else {
        return;
    };
    if let Ok(mut queues) = callbacks.queues.lock() {
        queues.input.push_back(index);
    }
    callbacks.wake.signal();
}

unsafe extern "C" fn on_output(
    _: *mut AMediaCodec,
    data: *mut c_void,
    index: i32,
    _: *mut AMediaCodecBufferInfo,
) {
    let Some(callbacks) = callback(data) else {
        return;
    };
    locked(&callbacks.output).arrived.push_back(index);
    callbacks.output_ready.notify_one();
}

unsafe extern "C" fn on_error(
    _: *mut AMediaCodec,
    data: *mut c_void,
    error: media_status_t,
    _: i32,
    _: *const std::ffi::c_char,
) {
    let Some(callbacks) = callback(data) else {
        return;
    };
    callbacks.failed(error.0);
}

/// Required even though the new format is not used: Android 11 calls each async callback once
/// userdata is set, without checking the pointer (`userdata != NULL || callback != NULL` in
/// NdkMediaCodec), so a missing one crashes the codec thread on the first output format change.
/// The format is the NDK's copy handed to the callback, so the callback deletes it.
unsafe extern "C" fn on_format_changed(
    _: *mut AMediaCodec,
    data: *mut c_void,
    format: *mut AMediaFormat,
) {
    if format.is_null() {
        return;
    }
    // SAFETY: format is a live AMediaFormat owned by this callback; the string it returns
    // lives as long as the format, and is copied before the format goes.
    let text = unsafe {
        let text = AMediaFormat_toString(format);
        let text = (!text.is_null()).then(|| CStr::from_ptr(text).to_string_lossy().into_owned());
        AMediaFormat_delete(format);
        text
    };
    let Some(text) = text else { return };
    log::info!("Decoder output format: {text}");
    if let Some(callbacks) = callback(data) {
        *locked(&callbacks.format) = Some(text);
        callbacks.decoder_changes.fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "C" fn on_rendered(_: *mut AMediaCodec, data: *mut c_void, _: i64, _: i64) {
    if let Some(callbacks) = callback(data) {
        callbacks.rendered.fetch_add(1, Ordering::Relaxed);
    }
}

struct Decoder {
    codec: NonNull<AMediaCodec>,
    has_rendered_callback: bool,
    started: bool,
    callbacks: Arc<Callbacks>,
    registration: Option<Registration>,
    renderer: Option<std::thread::JoinHandle<()>>,
}

// SAFETY: The codec is used under the Mutex that holds the decoder, and by the render thread
// through `Output`.
unsafe impl Send for Decoder {}

impl Drop for Decoder {
    fn drop(&mut self) {
        // The render thread ends before the codec stops; frames it has not shown go with it.
        if let Some(renderer) = self.renderer.take() {
            locked(&self.callbacks.output).stop = true;
            self.callbacks.output_ready.notify_one();
            let _ = renderer.join();
        }
        self.registration.take();
        // SAFETY: Codec is uniquely owned and accessed only under the Kotlin media monitor.
        unsafe {
            if self.started {
                AMediaCodec_stop(self.codec.as_ptr());
            }
            AMediaCodec_delete(self.codec.as_ptr());
        }
    }
}

fn status(value: media_status_t, operation: &str) -> Result<()> {
    ensure!(
        value == media_status_t::AMEDIA_OK,
        "{operation} ({})",
        value.0
    );
    Ok(())
}

struct Format(NonNull<AMediaFormat>);

impl Drop for Format {
    fn drop(&mut self) {
        // SAFETY: AMediaFormat_new returned this uniquely owned object.
        unsafe { AMediaFormat_delete(self.0.as_ptr()) };
    }
}

/// Configure the decoder, dropping the optional low-latency keys if the decoder rejects them.
/// Returns it with the attempt it accepted: which keys it runs with.
fn configure(media: &Video, csd: &[Vec<u8>], packet_size: usize) -> Result<(Decoder, u8)> {
    let mut attempt = 0;
    loop {
        match configure_attempt(media, csd, packet_size, attempt) {
            Ok(decoder) => return Ok((decoder, attempt)),
            Err(error) if attempt + 1 < CONFIGURE_ATTEMPTS => {
                log::warn!("Decoder configure attempt {attempt} failed: {error:#}");
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

fn configure_attempt(
    media: &Video,
    csd: &[Vec<u8>],
    packet_size: usize,
    attempt: u8,
) -> Result<Decoder> {
    // SAFETY: name is a valid nul-terminated codec name selected by Android.
    let codec = NonNull::new(unsafe { AMediaCodec_createCodecByName(media.name.as_ptr()) })
        .context("Не удалось создать аппаратный декодер")?;
    let mut decoder = Decoder {
        codec,
        has_rendered_callback: false,
        started: false,
        callbacks: media.callbacks.clone(),
        registration: None,
        renderer: None,
    };
    // SAFETY: AMediaFormat_new has no parameters and returns an owned object.
    let format = Format(
        NonNull::new(unsafe { AMediaFormat_new() }).context("Не удалось создать формат видео")?,
    );
    let f = format.0.as_ptr();
    let codec = codec.as_ptr();
    let registration = Registration::new(&decoder.callbacks)?;
    let user = registration.0 as *mut c_void;
    decoder.registration = Some(registration);
    let profile = &media.profile;
    // SAFETY: f, codec, and surface are live, and string keys and config buffers remain
    // valid while NDK copies them. userdata is opaque and used only as a lookup key.
    unsafe {
        AMediaFormat_setString(f, c"mime".as_ptr(), media.mime.as_ptr());
        AMediaFormat_setInt32(f, c"width".as_ptr(), profile.width);
        AMediaFormat_setInt32(f, c"height".as_ptr(), profile.height);
        AMediaFormat_setInt32(f, c"frame-rate".as_ptr(), profile.fps);
        AMediaFormat_setInt32(
            f,
            c"max-input-size".as_ptr(),
            (profile.width * profile.height * 3 / 2)
                .max(MIN_INPUT_SIZE)
                .max(i32::try_from(packet_size)?),
        );
        AMediaFormat_setInt32(
            f,
            c"color-range".as_ptr(),
            if profile.packing & 2 != 0 { 1 } else { 2 },
        );
        if profile.hdr() {
            AMediaFormat_setInt32(f, c"color-standard".as_ptr(), 6); // BT.2020
            AMediaFormat_setInt32(f, c"color-transfer".as_ptr(), 6); // ST.2084
            if let Some(bytes) = &media.hdr {
                AMediaFormat_setBuffer(
                    f,
                    c"hdr-static-info".as_ptr(),
                    bytes.as_ptr().cast(),
                    bytes.len(),
                );
            }
        }
        if attempt == 0 {
            for (key, value) in VENDOR_LOW_LATENCY[profile.vendor] {
                AMediaFormat_setInt32(f, key.as_ptr(), *value);
            }
        }
        if attempt <= 1 && profile.packing & 4 != 0 {
            AMediaFormat_setInt32(f, c"low-latency".as_ptr(), 1);
        }
        // Snapdragon decoders clock up for a high operating rate, others get realtime
        // priority; some decoders fail with both (as Moonlight, and as the Java path).
        if profile.packing & 16 != 0 {
            if attempt == 0 {
                AMediaFormat_setInt32(f, c"operating-rate".as_ptr(), i32::from(i16::MAX));
            }
        } else if attempt <= 1 {
            AMediaFormat_setInt32(f, c"priority".as_ptr(), 0);
        }
        for (key, bytes) in [c"csd-0", c"csd-1"].into_iter().zip(csd) {
            AMediaFormat_setBuffer(f, key.as_ptr(), bytes.as_ptr().cast(), bytes.len());
        }
        status(
            AMediaCodec_configure(codec, f, media.surface.0.as_ptr(), ptr::null_mut(), 0),
            "Настройка декодера",
        )?;
        status(
            AMediaCodec_setAsyncNotifyCallback(
                codec,
                AMediaCodecOnAsyncNotifyCallback {
                    onAsyncInputAvailable: Some(on_input),
                    onAsyncOutputAvailable: Some(on_output),
                    onAsyncFormatChanged: Some(on_format_changed),
                    onAsyncError: Some(on_error),
                },
                user,
            ),
            "Регистрация событий декодера",
        )?;

        // This API is present only on Android 13+. Avoid a link-time reference on API 29.
        type SetRendered = unsafe extern "C" fn(
            *mut AMediaCodec,
            AMediaCodecOnFrameRendered,
            *mut c_void,
        ) -> media_status_t;
        let symbol = libc::dlsym(
            libc::RTLD_DEFAULT,
            c"AMediaCodec_setOnFrameRenderedCallback".as_ptr(),
        );
        if !symbol.is_null() {
            // SAFETY: The resolved name is the NDK function with the exact signature above.
            let set_rendered: SetRendered = std::mem::transmute(symbol);
            decoder.has_rendered_callback =
                set_rendered(codec, Some(on_rendered), user) == media_status_t::AMEDIA_OK;
        }
        status(AMediaCodec_start(codec), "Запуск декодера")?;
    }
    decoder.started = true;
    {
        let mut output = locked(&decoder.callbacks.output);
        output.stop = false;
        output.pending = None;
        output.last_vsync = 0;
    }
    let (callbacks, codec) = (decoder.callbacks.clone(), CodecPtr(decoder.codec));
    decoder.renderer = Some(
        std::thread::Builder::new()
            .name("rustylight-render".into())
            .spawn(move || render(callbacks, codec))
            .context("Поток вывода кадров")?,
    );
    Ok(decoder)
}

fn monotonic_ns() -> Result<i64> {
    let mut time = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: clock_gettime writes the complete timespec on success.
    ensure!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, time.as_mut_ptr()) } == 0,
        "No monotonic clock"
    );
    // SAFETY: clock_gettime succeeded above.
    let time = unsafe { time.assume_init() };
    #[allow(clippy::unnecessary_cast)] // time_t is 32 bits on armv7.
    Ok(time.tv_sec as i64 * 1_000_000_000 + time.tv_nsec as i64)
}

impl Decoder {
    fn submit(&self, bytes: &[u8]) -> Result<bool> {
        let queues = &self.callbacks.queues;
        let index = queues
            .lock()
            .map_err(|_| anyhow::anyhow!("Decoder queue poisoned"))?
            .input
            .pop_front();
        let Some(index) = index else { return Ok(false) };
        let index = usize::try_from(index)?;
        let mut capacity = 0;
        let codec = self.codec.as_ptr();
        // SAFETY: The input callback has transferred ownership of index. The buffer
        // belongs to this codec until explicitly queued back below.
        let buffer = unsafe { AMediaCodec_getInputBuffer(codec, index, &mut capacity) };
        ensure!(
            !buffer.is_null() && capacity >= bytes.len(),
            "Пакет превышает размер буфера декодера"
        );
        let timestamp = u64::try_from(monotonic_ns()? / 1000)?;
        // SAFETY: NDK capacity was checked, bytes are initialized, and allocations cannot overlap.
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len());
            status(
                AMediaCodec_queueInputBuffer(codec, index, 0, bytes.len() as _, timestamp, 0),
                "Подача видео в декодер",
            )?;
        }
        Ok(true)
    }
}

struct VsyncWatch {
    callbacks: Weak<Callbacks>,
    choreographer: NonNull<AChoreographer>,
}

unsafe extern "C" fn on_vsync(time: i64, data: *mut c_void) {
    // SAFETY: Exactly one pending callback owns the Box transferred by arm_vsync.
    let watch = unsafe { Box::from_raw(data.cast::<VsyncWatch>()) };
    if let Some(callbacks) = watch.callbacks.upgrade()
        && callbacks.choreographer_active.load(Ordering::Acquire)
    {
        callbacks.vsync.store(time, Ordering::Relaxed);
        // Balanced pacing: the render thread shows the newest frame on this vsync. The lock
        // orders this store before its check, so the wakeup is not lost.
        drop(locked(&callbacks.output));
        callbacks.output_ready.notify_one();
        arm_vsync(watch);
    }
}

fn arm_vsync(watch: Box<VsyncWatch>) {
    let instance = watch.choreographer.as_ptr();
    // SAFETY: The watch may only be created on or recursively posted from this instance's
    // looper thread. Ownership passes to the next one-shot callback without aliasing.
    unsafe {
        AChoreographer_postFrameCallback64(instance, Some(on_vsync), Box::into_raw(watch).cast())
    };
}

pub(crate) struct Video {
    // Drop decoder before releasing the Surface (field declaration order).
    decoder: Option<Decoder>,
    callbacks: Arc<Callbacks>,
    surface: Surface,
    profile: Profile,
    name: CString,
    mime: CString,
    hdr: Option<[u8; 25]>,
    hdr_received: bool,
    first_video: Option<Instant>,
    next_idr: Option<Instant>,
    waiting_for_key: bool,
    /// Frames that came while the decoder had no free input: the first one of a stream
    /// before the codec offered any, and the ones a pause of the network delivered together.
    backlog: Backlog,
    received: u64,
    drops: u64,
    /// Frames that waited in the backlog.
    waited: u64,
    /// Keyframes asked from the host.
    keyframes: u64,
    /// Frames discarded while a keyframe was on its way.
    skipped: u64,
    /// The configure attempt the decoder accepted (see `configure_attempt`), once it runs.
    attempt: Option<u8>,
}

// SAFETY: ANativeWindow is reference counted and thread-safe; it is used under the Mutex that
// holds this Surface.
unsafe impl Send for Surface {}

impl Video {
    /// Frames that never reached the decoder.
    fn drop_input(&mut self, frames: u64) {
        self.drops += frames;
        if let Some(report) = self.callbacks.report.get() {
            report.dropped(frames);
        }
    }

    fn request_idr(&mut self) -> bool {
        self.waiting_for_key = true;
        let now = Instant::now();
        if self.next_idr.is_some_and(|next| now < next) {
            return false;
        }
        self.next_idr = Some(now + Duration::from_millis(250));
        self.keyframes += 1;
        true
    }

    fn hdr(&mut self, enabled: bool, info: Option<[u8; 25]>) -> Result<()> {
        if self.profile.hdr() {
            ensure!(enabled, "Хост прекратил передачу HDR10");
            self.hdr = info;
            self.hdr_received = true;
        }
        Ok(())
    }

    /// Returns whether to ask the host for a keyframe.
    fn video(
        &mut self,
        env: &mut Env<'_>,
        output: &JObject<'_>,
        mut bytes: Vec<u8>,
    ) -> Result<bool> {
        self.received += 1;
        self.submit_pending()?;
        if self.decoder.is_none()
            && self.profile.hdr()
            && !self.hdr_received
            && self.first_video.get_or_insert_with(Instant::now).elapsed()
                < Duration::from_millis(250)
        {
            return Ok(self.request_idr());
        }
        if self.decoder.is_none() || self.waiting_for_key {
            let needs_config = self.decoder.is_none();
            // Only the cold path asks Kotlin to parse the access unit. videoConfig copies
            // the parameter sets and never keeps the buffer reference.
            let config = env.with_local_frame(8, |env| -> Result<Option<Vec<Vec<u8>>>> {
                // SAFETY: bytes is live and uniquely owned until this local frame returns.
                let buffer =
                    unsafe { env.new_direct_byte_buffer(bytes.as_mut_ptr(), bytes.len()) }?;
                let result = env
                    .call_method(
                        output,
                        jni_str!("videoConfig"),
                        jni_sig!("(Ljava/nio/ByteBuffer;Z)[[B"),
                        &[JValue::Object(&buffer), JValue::Bool(needs_config)],
                    )?
                    .l()?;
                if result.is_null() {
                    return Ok(None);
                }
                let result = env.cast_local::<JObjectArray<JByteArray>>(result)?;
                let mut config = Vec::new();
                for index in 0..result.len(env)? {
                    let part = result.get_element(env, index)?;
                    config.push(env.convert_byte_array(part)?);
                }
                Ok(Some(config))
            })?;
            let Some(config) = config else {
                self.skipped += 1;
                return Ok(self.request_idr());
            };
            if needs_config {
                let (decoder, attempt) = configure(self, &config, bytes.len())?;
                self.decoder = Some(decoder);
                self.attempt = Some(attempt);
                self.callbacks
                    .decoder_changes
                    .fetch_add(1, Ordering::Relaxed);
                env.call_method(output, jni_str!("nativeVideoStarted"), jni_sig!("()V"), &[])?;
            }
            self.waiting_for_key = false;
        }
        let decoder = self.decoder.as_ref().context("Нет аппаратного декодера")?;
        // Frames that wait go first: this one joins them even if an input has just come free.
        if self.backlog.is_empty() && decoder.submit(&bytes)? {
            return Ok(false);
        }
        // No free input: an async codec has not published its first one yet, or a pause of
        // the network delivered several frames together and the decoder is busy with them.
        match self.backlog.hold(bytes) {
            Ok(()) => {
                self.waited += 1;
                if self.profile.pacing == Pacing::All {
                    let mut output = locked(&self.callbacks.output);
                    // The first frame of a stream waits for the codec, not behind a pause.
                    if output.submitted > 0 {
                        output.late += 1;
                    }
                }
                Ok(false)
            }
            Err(lost) => {
                // The decoder is not catching up: start again from a keyframe.
                locked(&self.callbacks.output).late = 0;
                self.drop_input(lost);
                Ok(self.request_idr())
            }
        }
    }

    /// Decoder errors, and the frames held until the codec offers an input buffer.
    fn drain(&mut self) -> Result<()> {
        self.submit_pending()?;
        if self.decoder.is_none() {
            return Ok(());
        }
        let error = self
            .callbacks
            .queues
            .lock()
            .map_err(|_| anyhow::anyhow!("Decoder queue poisoned"))?
            .error
            .take();
        if let Some(error) = error {
            anyhow::bail!("Ошибка аппаратного декодера ({error})");
        }
        Ok(())
    }

    fn submit_pending(&mut self) -> Result<()> {
        let Some(decoder) = &self.decoder else {
            return Ok(());
        };
        self.backlog.feed(|frame| decoder.submit(frame))
    }
}

pub(crate) struct Audio {
    output: Option<Speaker>,
    layout: rustylight_app::AudioLayout,
    effects: bool,
    /// The speaker failed and is opened again from then on.
    reopen_at: Option<Instant>,
}

impl Audio {
    fn audio(&mut self, env: &mut Env<'_>, output: &JObject<'_>, bytes: &[u8]) -> Result<()> {
        if self.reopen_at.is_some_and(|at| Instant::now() < at) {
            return Ok(());
        }
        if self.output.is_none() {
            let speaker = Speaker::open(&self.layout, self.effects)?;
            self.reopen_at = None;
            if let Some(session) = speaker.effect_session() {
                env.call_method(
                    output,
                    jni_str!("openAudioEffects"),
                    jni_sig!("(I)V"),
                    &[JValue::Int(session)],
                )?;
            }
            self.output = Some(speaker);
            env.call_method(output, jni_str!("nativeAudioStarted"), jni_sig!("()V"), &[])?;
        }
        let played = self.output.as_mut().context("Нет аудиовыхода")?.play(bytes);
        if let Err(error) = played {
            self.speaker_failed(&error);
        }
        Ok(())
    }

    /// Closes a speaker that stopped taking sound; it opens again on the next packet after a
    /// pause, on whatever output the system routes to then.
    fn speaker_failed(&mut self, error: &anyhow::Error) {
        log::warn!("Audio output failed, reopening it: {error:#}");
        self.output = None;
        self.reopen_at = Some(Instant::now() + Duration::from_millis(300));
    }

    /// Whether sound is still waiting for room in the device's buffer.
    fn drain(&mut self) -> bool {
        match self.output.as_mut().map(Speaker::drain) {
            Some(Ok(pending)) => pending,
            Some(Err(error)) => {
                self.speaker_failed(&error);
                false
            }
            None => false,
        }
    }
}

/// The native pipeline behind a Kotlin handle. Video and audio have their own locks: the
/// stream's receiving threads feed them directly once [`Shared::attach`] set the sinks, the
/// codec callbacks show the frames, and the session executor only drains errors and reads stats.
pub(crate) struct Shared {
    video: Mutex<Video>,
    audio: Mutex<Audio>,
    callbacks: Arc<Callbacks>,
    /// What went wrong on a receiving thread; the executor's next drain reports it, and Kotlin
    /// moves to the Java pipeline.
    failure: Mutex<Option<anyhow::Error>>,
    /// The stream's sinks while frames bypass the executor.
    sinks: Mutex<Option<rustylight_app::MediaSinks>>,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Shared {
    fn direct(&self) -> bool {
        locked(&self.sinks).is_some()
    }

    /// A frame from the event queue: before the sinks took over, or never if they did.
    pub(crate) fn video(
        &self,
        env: &mut Env<'_>,
        output: &JObject<'_>,
        bytes: Vec<u8>,
    ) -> Result<bool> {
        if self.direct() {
            // Queued before the sinks took over; the sink path starts from a keyframe.
            return Ok(false);
        }
        locked(&self.video).video(env, output, bytes)
    }

    pub(crate) fn audio(
        &self,
        env: &mut Env<'_>,
        output: &JObject<'_>,
        bytes: &[u8],
    ) -> Result<()> {
        if self.direct() {
            return Ok(());
        }
        locked(&self.audio).audio(env, output, bytes)
    }

    pub(crate) fn hdr(&self, enabled: bool, info: Option<[u8; 25]>) -> Result<()> {
        locked(&self.video).hdr(enabled, info)
    }

    fn drain(&self) -> Result<bool> {
        if let Some(error) = locked(&self.failure).take() {
            return Err(error);
        }
        let audio_pending = locked(&self.audio).drain();
        locked(&self.video).drain()?;
        Ok(audio_pending)
    }

    /// The first error wins; frames stop until Kotlin replaces this pipeline.
    fn fail(&self, error: anyhow::Error) {
        log::warn!("Native media failed on the receiving thread: {error:#}");
        locked(&self.failure).get_or_insert(error);
        self.callbacks.wake.signal();
    }

    fn failed(&self) -> bool {
        locked(&self.failure).is_some()
    }

    /// Video and audio go straight from the stream's receiving threads to the codec and the
    /// speaker. Each thread joins the JVM once, for the Kotlin calls of the cold path.
    fn attach(self: &Arc<Self>, env: &mut Env<'_>, output: &JObject<'_>) -> Result<()> {
        let vm = Arc::new(env.get_java_vm()?);
        let target: Arc<Global<JObject<'static>>> = Arc::new(env.new_global_ref(output)?);
        with_client(|client| {
            let stream = client.stream().context("Нет активного потока")?;
            let _ = locked(&self.video)
                .callbacks
                .report
                .set(stream.decoder_report());
            let keyframes = stream.input_sender();
            let shared = self.clone();
            let (jvm, pipeline) = (vm.clone(), target.clone());
            stream.set_video_sink(move |bytes| {
                if shared.failed() {
                    return true;
                }
                // A permanent attachment, made once per receiving thread.
                let outcome = jvm.attach_current_thread(|env| -> Result<bool> {
                    let outcome = locked(&shared.video).video(env, pipeline.as_obj(), bytes);
                    if env.exception_check() {
                        env.exception_clear();
                    }
                    outcome
                });
                match outcome {
                    Ok(true) => {
                        let _ = keyframes.send(rustylight_app::Input::Idr);
                    }
                    Ok(false) => {}
                    Err(error) => shared.fail(error),
                }
                true
            });
            let shared = self.clone();
            stream.set_audio_sink(move |bytes| {
                if shared.failed() {
                    return;
                }
                let outcome = vm.attach_current_thread(|env| -> Result<()> {
                    let outcome = locked(&shared.audio).audio(env, target.as_obj(), &bytes);
                    if env.exception_check() {
                        env.exception_clear();
                    }
                    outcome
                });
                if let Err(error) = outcome {
                    shared.fail(error);
                }
            });
            *locked(&self.sinks) = Some(stream.media_sinks());
            Ok(())
        })
    }

    /// Frames go to the event queue again. A sink call in progress ends first.
    fn detach(&self) {
        if let Some(sinks) = locked(&self.sinks).take() {
            sinks.clear();
        }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.callbacks
            .choreographer_active
            .store(false, Ordering::Release);
    }
}

/// # Safety
/// The handle comes from `createMedia` and `closeMedia` has not consumed it yet. Kotlin keeps
/// it until then.
pub(crate) unsafe fn get<'a>(handle: jlong) -> &'a Shared {
    // SAFETY: createMedia leaked one Arc for the handle; it lives until closeMedia.
    unsafe { &*(handle as usize as *const Shared) }
}

/// # Safety
/// As [`get`].
unsafe fn get_arc(handle: jlong) -> Arc<Shared> {
    let pointer = handle as usize as *const Shared;
    // SAFETY: The handle owns one strong count; this adds one for the caller.
    unsafe {
        Arc::increment_strong_count(pointer);
        Arc::from_raw(pointer)
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_createMedia(
    mut env: EnvUnowned<'_>,
    _: JObject<'_>,
    surface: JObject<'_>,
    name: JString<'_>,
    mime: JString<'_>,
    profile: JIntArray<'_>,
    runnable: JObject<'_>,
) -> jlong {
    native_boundary(&mut env, 0, |env| {
        let mut settings = [0; 6];
        profile.get_region(env, 0, &mut settings)?;
        let profile = Profile::parse(settings)?;
        let name = CString::new(name.try_to_string(env)?)?;
        let mime = CString::new(mime.try_to_string(env)?)?;
        let wake = JavaWake::new(env, &runnable)?;
        let layout =
            with_client(|client| Ok(client.audio_layout().context("Не согласован звук")?.clone()))?;
        // SAFETY: The caller provides a valid Android Surface local reference and JNIEnv.
        let surface = Surface(
            NonNull::new(unsafe {
                ANativeWindow_fromSurface(env.get_raw().cast(), surface.as_raw().cast())
            })
            .context("Поверхность видео недоступна")?,
        );
        let callbacks = Arc::new(Callbacks {
            wake,
            queues: Mutex::default(),
            choreographer_active: AtomicBool::new(profile.pacing == Pacing::Balanced),
            vsync: AtomicI64::new(0),
            rendered: AtomicU64::new(0),
            output: Mutex::new(Output::new(profile.pacing, profile.fps)),
            output_ready: Condvar::new(),
            report: OnceLock::new(),
            format: Mutex::new(None),
            decoder_changes: AtomicU64::new(0),
        });
        let effects = profile.packing & 8 != 0;
        let backlog = Backlog::new(profile.fps);
        let shared = Arc::new(Shared {
            video: Mutex::new(Video {
                decoder: None,
                callbacks: callbacks.clone(),
                surface,
                profile,
                name,
                mime,
                hdr: None,
                hdr_received: false,
                first_video: None,
                next_idr: None,
                waiting_for_key: true,
                backlog,
                received: 0,
                drops: 0,
                waited: 0,
                keyframes: 0,
                skipped: 0,
                attempt: None,
            }),
            audio: Mutex::new(Audio {
                output: None,
                layout,
                effects,
                reopen_at: None,
            }),
            callbacks,
            failure: Mutex::new(None),
            sinks: Mutex::new(None),
        });
        Ok(Arc::into_raw(shared) as usize as jlong)
    })
}

/// Moves video and audio onto the stream's receiving threads. Kotlin calls this once, right
/// after `createMedia`; a failure leaves the executor path in place.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_attachMediaSinks(
    mut env: EnvUnowned<'_>,
    _: JObject<'_>,
    handle: jlong,
    output: JObject<'_>,
) {
    native_boundary(&mut env, (), |env| {
        // SAFETY: Kotlin passes the live handle under the pipeline monitor.
        let shared = unsafe { get_arc(handle) };
        shared.attach(env, &output)
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_startMediaVsync(
    mut env: EnvUnowned<'_>,
    _: JObject<'_>,
    handle: jlong,
) {
    native_boundary(&mut env, (), |_| {
        // SAFETY: Kotlin invokes this under the pipeline monitor on its main thread.
        let media = unsafe { get(handle) };
        // SAFETY: This JNI method is invoked only from Kotlin's main Looper.
        let choreographer = NonNull::new(unsafe { AChoreographer_getInstance() })
            .context("Нет синхронизации с экраном")?;
        arm_vsync(Box::new(VsyncWatch {
            callbacks: Arc::downgrade(&media.callbacks),
            choreographer,
        }));
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_drainMedia(
    mut env: EnvUnowned<'_>,
    _: JObject<'_>,
    handle: jlong,
) -> jboolean {
    native_boundary(&mut env, false, |_| {
        // SAFETY: Kotlin holds the pipeline monitor during this call.
        unsafe { get(handle) }.drain()
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_mediaStat(
    _: EnvUnowned<'_>,
    _: JObject<'_>,
    handle: jlong,
    kind: jint,
) -> jlong {
    // SAFETY: Kotlin holds the pipeline monitor during this call.
    let media = unsafe { get(handle) };
    let output = || locked(&media.callbacks.output);
    match kind {
        0 => locked(&media.video).received as jlong,
        1 => media.callbacks.rendered.load(Ordering::Relaxed) as jlong,
        2 => (locked(&media.video).drops + output().drops) as jlong,
        3 => locked(&media.audio)
            .output
            .as_ref()
            .map_or(0, Speaker::drops) as jlong,
        4 => output().submitted as jlong,
        5 => i64::from(
            locked(&media.video)
                .decoder
                .as_ref()
                .is_some_and(|decoder| decoder.has_rendered_callback),
        ),
        6 => locked(&media.video).waited as jlong,
        7 => locked(&media.video).keyframes as jlong,
        8 => locked(&media.video).skipped as jlong,
        9 => media.callbacks.decoder_changes.load(Ordering::Relaxed) as jlong,
        // -1 until a decoder runs.
        10 => locked(&media.video).attempt.map_or(-1, jlong::from),
        _ => 0,
    }
}

/// The output format the decoder announced last, as the system prints it; null before it did.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_mediaOutputFormat(
    mut env: EnvUnowned<'_>,
    _: JObject<'_>,
    handle: jlong,
) -> jstring {
    native_boundary(&mut env, ptr::null_mut(), |env| {
        // SAFETY: Kotlin holds the pipeline monitor during this call.
        let media = unsafe { get(handle) };
        let format = locked(&media.callbacks.format).clone();
        Ok(match format {
            Some(format) => env.new_string(format)?.into_raw(),
            None => ptr::null_mut(),
        })
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_rustylight_client_Native_closeMedia(
    _: EnvUnowned<'_>,
    _: JObject<'_>,
    handle: jlong,
) {
    // SAFETY: Kotlin holds the pipeline monitor and consumes this handle once.
    let shared = unsafe { Arc::from_raw(handle as usize as *const Shared) };
    // The sinks hold the other references; after this no receiving thread touches the codec.
    shared.detach();
    drop(shared);
}
