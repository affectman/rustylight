//! LG NDL DirectMedia, API 2 (webOS 5 and newer): the TV's own decoder takes the compressed
//! video and PCM sound and shows the picture on its video plane, under the app's window.
//!
//! The library is loaded with dlopen, so the app starts (and reports why) on a TV without it.
//! The declarations follow `NDL_directmedia_v2.h` of webosbrew/webos-userland (Unlicense).
use anyhow::{Context, Result, anyhow, bail, ensure};
use rustylight_app::{Client, VideoCodec};
use rustylight_tv::{session::Media, settings::Agreed};
use std::{
    collections::VecDeque,
    ffi::{CStr, CString, c_char, c_int, c_longlong, c_uint, c_void},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::Instant,
};

/// Frames waiting for the feeding thread: about a quarter of a second at 60 frames a second.
const QUEUED_FRAMES: usize = 16;

const LIBRARY: &CStr = c"libNDL_directmedia.so.1";

const VIDEO_H264: c_int = 1;
const VIDEO_H265: c_int = 2;
const VIDEO_AV1: c_int = 4;
const AUDIO_PCM: c_int = 1;
const PCM_48KHZ: c_int = 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct VideoInfo {
    width: c_int,
    height: c_int,
    kind: c_int,
    unknown1: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PcmInfo {
    kind: c_int,
    unknown1: c_int,
    format: *const c_char,
    layout: *const c_char,
    channel_mode: *const c_char,
    sample_rate: c_int,
}

/// The C union also holds an Opus description with a `double`, hence the alignment.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
union AudioInfo {
    kind: c_int,
    pcm: PcmInfo,
    padding: [u8; 32],
}

#[repr(C)]
struct DataInfo {
    video: VideoInfo,
    audio: AudioInfo,
}

type ResourceReleased = extern "C" fn(*const c_char);
type LoadCallback = extern "C" fn(c_int, c_longlong, *const c_char);
type HdrInfo = unsafe extern "C" fn(
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
) -> c_int;

/// The functions this app uses, resolved once.
struct Api {
    init: unsafe extern "C" fn(*const c_char, ResourceReleased) -> c_int,
    quit: unsafe extern "C" fn() -> c_int,
    load: unsafe extern "C" fn(*mut DataInfo, LoadCallback) -> c_int,
    unload: unsafe extern "C" fn() -> c_int,
    video_play: unsafe extern "C" fn(*mut c_void, c_uint, c_longlong) -> c_int,
    audio_play: unsafe extern "C" fn(*mut c_void, c_uint, c_longlong) -> c_int,
    set_hdr: HdrInfo,
    error: unsafe extern "C" fn() -> *const c_char,
}

/// Set by the TV when it takes the decoder away (another app, the TV's own player).
static RELEASED: AtomicBool = AtomicBool::new(false);

fn c_text(text: *const c_char) -> String {
    if text.is_null() {
        String::new()
    } else {
        // SAFETY: the callers pass NUL-terminated strings valid for the call.
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    }
}

extern "C" fn resource_released(kind: *const c_char) {
    log::warn!("NDL released the media resource: {}", c_text(kind));
    RELEASED.store(true, Ordering::Relaxed);
}

extern "C" fn load_finished(kind: c_int, time: c_longlong, message: *const c_char) {
    log::info!("NDL load callback: {kind} {time} {}", c_text(message));
}

impl Api {
    fn open() -> Result<Self> {
        // SAFETY: dlopen with a valid C string; the handle stays loaded for the process.
        let handle = unsafe { libc::dlopen(LIBRARY.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) };
        if handle.is_null() {
            bail!("{}", dl_error());
        }
        let symbol = |name: &CStr| -> Result<*mut c_void> {
            // SAFETY: a live handle and a NUL-terminated name.
            let address = unsafe { libc::dlsym(handle, name.as_ptr()) };
            ensure!(
                !address.is_null(),
                "{}: {}",
                name.to_string_lossy(),
                dl_error()
            );
            Ok(address)
        };
        // SAFETY: each symbol is the C function of the declared signature (NDL API 2).
        unsafe {
            Ok(Self {
                init: function(symbol(c"NDL_DirectMediaInit")?),
                quit: function(symbol(c"NDL_DirectMediaQuit")?),
                load: function(symbol(c"NDL_DirectMediaLoad")?),
                unload: function(symbol(c"NDL_DirectMediaUnload")?),
                video_play: function(symbol(c"NDL_DirectVideoPlay")?),
                audio_play: function(symbol(c"NDL_DirectAudioPlay")?),
                set_hdr: function(symbol(c"NDL_DirectVideoSetHDRInfo")?),
                error: function(symbol(c"NDL_DirectMediaGetError")?),
            })
        }
    }

    fn last_error(&self) -> String {
        // SAFETY: returns a library-owned string or null.
        let text = c_text(unsafe { (self.error)() });
        if text.is_empty() {
            "unknown error".into()
        } else {
            text
        }
    }
}

/// A resolved symbol as the function pointer type `F`.
///
/// # Safety
/// `F` must be the `extern "C"` function pointer type of the symbol.
unsafe fn function<F: Copy>(address: *mut c_void) -> F {
    assert_eq!(size_of::<F>(), size_of::<*mut c_void>());
    // SAFETY: same size; the caller vouches for the type.
    unsafe { std::mem::transmute_copy(&address) }
}

fn dl_error() -> String {
    // SAFETY: dlerror returns a thread-local message or null.
    let text = c_text(unsafe { libc::dlerror() });
    if text.is_empty() {
        "dlopen failed".into()
    } else {
        text
    }
}

/// How each frame's presentation time is given to NDL. Which one keeps the latency lowest
/// is checked on the TV; `RUSTYLIGHT_NDL_PTS` (`us`, `ns`) picks another without a rebuild.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pts {
    Zero,
    Micros,
    Nanos,
}

impl Pts {
    fn from_env() -> Self {
        match std::env::var("RUSTYLIGHT_NDL_PTS").as_deref() {
            Ok("us") => Self::Micros,
            Ok("ns") => Self::Nanos,
            _ => Self::Zero,
        }
    }

    fn of(self, origin: Instant) -> c_longlong {
        let elapsed = origin.elapsed();
        match self {
            Self::Zero => 0,
            Self::Micros => c_longlong::try_from(elapsed.as_micros()).unwrap_or(c_longlong::MAX),
            Self::Nanos => c_longlong::try_from(elapsed.as_nanos()).unwrap_or(c_longlong::MAX),
        }
    }
}

/// What the receiving threads and the video feeding thread share. NDL is called under one lock.
/// Video goes through a thread of its own: a slow `NDL_DirectVideoPlay` held up the receiving
/// thread (packets pile up in the socket and get lost) and, through the lock, the sound.
struct Feed {
    api: Arc<Api>,
    gate: Mutex<()>,
    origin: Instant,
    pts: Pts,
    audio: Mutex<(opus::MSDecoder, Vec<i16>)>,
    frames: AtomicU64,
    failures: AtomicU64,
    queue: Mutex<VecDeque<Vec<u8>>>,
    queued: Condvar,
    stop: AtomicBool,
    /// NDL refused a frame: the next one is refused to the stream, which then drops what
    /// follows until a keyframe and asks the host for one.
    refuse: AtomicBool,
}

impl Feed {
    /// The video sink, on the receiving thread: hands the frame over and returns.
    fn offer(&self, frame: Vec<u8>) -> bool {
        if self.refuse.swap(false, Ordering::Relaxed) {
            return false;
        }
        let mut queue = self.queue.lock().expect("NDL queue poisoned");
        if queue.len() >= QUEUED_FRAMES {
            return false;
        }
        queue.push_back(frame);
        drop(queue);
        self.queued.notify_one();
        true
    }

    /// The feeding thread, until `stop`.
    fn feed(&self) {
        rustylight_app::raise_current_thread();
        loop {
            let frame = {
                let mut queue = self.queue.lock().expect("NDL queue poisoned");
                loop {
                    if self.stop.load(Ordering::Acquire) {
                        return;
                    }
                    if let Some(frame) = queue.pop_front() {
                        break frame;
                    }
                    queue = self.queued.wait(queue).expect("NDL queue poisoned");
                }
            };
            if !self.video(frame) {
                self.refuse.store(true, Ordering::Relaxed);
            }
        }
    }

    fn halt(&self) {
        self.stop.store(true, Ordering::Release);
        // Under the lock, so the feeder cannot miss it between its check and its wait.
        drop(self.queue.lock());
        self.queued.notify_all();
    }

    fn video(&self, mut frame: Vec<u8>) -> bool {
        let Ok(length) = c_uint::try_from(frame.len()) else {
            return false;
        };
        let _gate = self.gate.lock().expect("NDL lock poisoned");
        // SAFETY: a valid buffer of `length` bytes for the call; NDL copies it.
        let status = unsafe {
            (self.api.video_play)(frame.as_mut_ptr().cast(), length, self.pts.of(self.origin))
        };
        if status == 0 {
            self.frames.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            if self
                .failures
                .fetch_add(1, Ordering::Relaxed)
                .is_multiple_of(120)
            {
                log::warn!("NDL refused a frame: {}", self.api.last_error());
            }
            false
        }
    }

    fn audio(&self, packet: &[u8]) {
        let mut guard = self.audio.lock().expect("audio decoder poisoned");
        let (decoder, pcm) = &mut *guard;
        // An empty packet is a lost one: Opus conceals it.
        let frames = match decoder.decode(packet, pcm, false) {
            Ok(frames) => frames,
            Err(error) => {
                log::debug!("Opus could not decode a packet: {error}");
                match decoder.decode(&[], pcm, false) {
                    Ok(frames) => frames,
                    Err(_) => return,
                }
            }
        };
        let bytes = frames * 2 * std::mem::size_of::<i16>();
        let Ok(length) = c_uint::try_from(bytes) else {
            return;
        };
        let _gate = self.gate.lock().expect("NDL lock poisoned");
        // SAFETY: `pcm` holds `frames` decoded stereo frames; NDL copies them.
        let status = unsafe {
            (self.api.audio_play)(pcm.as_mut_ptr().cast(), length, self.pts.of(self.origin))
        };
        if status != 0
            && self
                .failures
                .fetch_add(1, Ordering::Relaxed)
                .is_multiple_of(120)
        {
            log::warn!("NDL refused audio: {}", self.api.last_error());
        }
    }
}

/// The NDL decoder as the session's [`Media`].
pub struct NdlMedia {
    api: Arc<Api>,
    feed: Option<Arc<Feed>>,
    feeder: Option<JoinHandle<()>>,
}

impl NdlMedia {
    /// Loads NDL and registers the app with it.
    pub fn open(app_id: &str) -> Result<Self> {
        let api = Arc::new(Api::open().context("NDL DirectMedia недоступен на этом ТВ")?);
        let app_id = CString::new(app_id)?;
        // SAFETY: a valid C string and a callback that lives for the process.
        let status = unsafe { (api.init)(app_id.as_ptr(), resource_released) };
        ensure!(status == 0, "NDL_DirectMediaInit: {}", api.last_error());
        Ok(Self {
            api,
            feed: None,
            feeder: None,
        })
    }

    /// The codecs NDL API 2 takes on webOS 5 and newer. AV1 decoding depends on the TV's
    /// chip, so it is offered only when asked for (`RUSTYLIGHT_NDL_AV1=1`) until checked.
    pub fn codecs() -> Vec<VideoCodec> {
        let mut codecs = vec![VideoCodec::H264, VideoCodec::Hevc];
        if std::env::var_os("RUSTYLIGHT_NDL_AV1").is_some() {
            codecs.push(VideoCodec::Av1);
        }
        codecs
    }

    /// Frames NDL took since the stream started, for the metrics.
    pub fn frames(&self) -> u64 {
        self.feed
            .as_ref()
            .map_or(0, |feed| feed.frames.load(Ordering::Relaxed))
    }

    /// Whether the TV took the decoder away since the last call.
    pub fn take_released() -> bool {
        RELEASED.swap(false, Ordering::Relaxed)
    }

    fn unload(&mut self) {
        if let Some(feed) = self.feed.take() {
            // The sinks were cleared first; the feeder ends with the frame it is feeding.
            feed.halt();
            if let Some(feeder) = self.feeder.take() {
                let _ = feeder.join();
            }
            // SAFETY: no feed uses NDL any more.
            let status = unsafe { (self.api.unload)() };
            if status != 0 {
                log::warn!("NDL_DirectMediaUnload: {}", self.api.last_error());
            }
        }
    }
}

impl Drop for NdlMedia {
    fn drop(&mut self) {
        self.unload();
        // SAFETY: registered in `open`.
        unsafe { (self.api.quit)() };
    }
}

impl Media for NdlMedia {
    fn attach(&mut self, client: &Client, agreed: &Agreed) -> Result<()> {
        self.unload();
        let stream = client.stream().ok_or_else(|| anyhow!("Поток не запущен"))?;
        let decoder = match client.audio_layout() {
            Some(layout) if layout.mapping.len() == 2 => opus::MSDecoder::new(
                48_000,
                layout.streams,
                layout.coupled_streams,
                &layout.mapping,
            )?,
            Some(_) => bail!("Хост согласовал не стереозвук"),
            None => opus::MSDecoder::new(48_000, 1, 1, &[0, 1])?,
        };
        let kind = match agreed.codec {
            VideoCodec::H264 => VIDEO_H264,
            VideoCodec::Hevc => VIDEO_H265,
            VideoCodec::Av1 => VIDEO_AV1,
        };
        let mut info = DataInfo {
            video: VideoInfo {
                width: c_int::try_from(agreed.profile.width)?,
                height: c_int::try_from(agreed.profile.height)?,
                kind,
                unknown1: 0,
            },
            audio: AudioInfo {
                pcm: PcmInfo {
                    kind: AUDIO_PCM,
                    unknown1: 0,
                    format: c"S16LE".as_ptr(),
                    layout: c"interleaved".as_ptr(),
                    channel_mode: c"stereo".as_ptr(),
                    sample_rate: PCM_48KHZ,
                },
            },
        };
        // SAFETY: `info` and its static strings live through the call; the callback is static.
        let status = unsafe { (self.api.load)(&mut info, load_finished) };
        ensure!(
            status == 0,
            "NDL_DirectMediaLoad: {}",
            self.api.last_error()
        );
        RELEASED.store(false, Ordering::Relaxed);
        let feed = Arc::new(Feed {
            api: self.api.clone(),
            gate: Mutex::new(()),
            origin: Instant::now(),
            pts: Pts::from_env(),
            // 120 ms of stereo at 48 kHz: more than one Opus packet ever holds.
            audio: Mutex::new((decoder, vec![0; 5760 * 2])),
            frames: AtomicU64::new(0),
            failures: AtomicU64::new(0),
            queue: Mutex::new(VecDeque::with_capacity(QUEUED_FRAMES)),
            queued: Condvar::new(),
            stop: AtomicBool::new(false),
            refuse: AtomicBool::new(false),
        });
        let feeder = feed.clone();
        self.feeder = Some(
            std::thread::Builder::new()
                .name("ndl-video".into())
                .spawn(move || feeder.feed())?,
        );
        let video = feed.clone();
        stream.set_video_sink(move |frame| video.offer(frame));
        let audio = feed.clone();
        stream.set_audio_sink(move |packet| audio.audio(&packet));
        log::info!(
            "NDL loaded: {:?} {}x{}, PTS {:?}",
            agreed.codec,
            agreed.profile.width,
            agreed.profile.height,
            feed.pts
        );
        self.feed = Some(feed);
        Ok(())
    }

    fn detach(&mut self, client: &Client) {
        if let Some(stream) = client.stream() {
            stream.media_sinks().clear();
        }
        self.unload();
    }

    fn hdr(&mut self, enabled: bool, metadata: Option<[u16; 12]>) {
        let Some(fields) = metadata.filter(|_| enabled) else {
            return;
        };
        let f = fields.map(c_int::from);
        let _gate = self.feed.as_ref().map(|feed| feed.gate.lock());
        // SAFETY: plain integers; NDL keeps no pointer.
        let status = unsafe {
            (self.api.set_hdr)(
                f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7], f[8], f[9], f[10], f[11],
            )
        };
        if status != 0 {
            log::warn!("NDL_DirectVideoSetHDRInfo: {}", self.api.last_error());
        }
    }
}
