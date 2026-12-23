use anyhow::{Result, anyhow};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use rustylight_app::{HdrMetadata, Profile, StreamOptions, VideoCodec};
use sdl2::video::Window;
use std::ffi::c_void;
#[cfg(target_os = "macos")]
use std::ptr::NonNull;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub mod caps;
mod fault;
pub use caps::Caps;
use fault::Fault;
pub use fault::{Health, Reopens};
#[cfg(target_os = "linux")]
mod linux;
mod worker;
#[cfg(target_os = "linux")]
pub(crate) use linux::prepare;

unsafe extern "C" {
    fn rl_open(
        view: *mut c_void,
        w: u32,
        h: u32,
        fps: u32,
        options: i32,
        out: *mut *mut c_void,
    ) -> i32;
    fn rl_close(p: *mut c_void);
    fn rl_flush(p: *mut c_void);
    fn rl_fault_class(status: i32) -> i32;
    fn rl_probe(caps: *mut RawCaps) -> i32;
    #[cfg(not(target_os = "linux"))]
    fn rl_set_hdr_metadata(p: *mut c_void, fields: *const u16) -> i32;
    #[cfg(windows)]
    fn rl_decode(p: *mut c_void, data: *const u8, len: u32, outputs: *mut u32) -> i32;
    #[cfg(windows)]
    fn rl_present(p: *mut c_void, shown: *mut u32) -> i32;
    #[cfg(windows)]
    fn rl_wait(p: *mut c_void, wake: *mut c_void, ms: u32) -> i32;
    #[cfg(windows)]
    fn rl_replaced(p: *mut c_void) -> u64;
    #[cfg(windows)]
    fn rl_set_overlay(p: *mut c_void, text: *const std::ffi::c_char) -> i32;
    #[cfg(target_os = "macos")]
    fn rl_push(p: *mut c_void, data: *const u8, len: u32, shown: *mut u32) -> i32;
    #[cfg(target_os = "macos")]
    fn rl_reset_session(p: *mut c_void);
    #[cfg(target_os = "macos")]
    fn rl_set_presentation(p: *mut c_void, mode: i32) -> i32;
    #[cfg(target_os = "macos")]
    fn rl_presented(p: *mut c_void, frames: *mut u64) -> i32;
    #[cfg(target_os = "macos")]
    fn rl_submitted(p: *mut c_void) -> u32;
    #[cfg(target_os = "macos")]
    fn rl_render_failed(p: *mut c_void) -> i32;
    #[cfg(target_os = "macos")]
    fn rl_output_shader(p: *mut c_void) -> i32;
    #[cfg(target_os = "macos")]
    fn rl_prepare_window(view: *mut c_void, spaces: i32) -> i32;
    #[cfg(target_os = "macos")]
    fn rl_in_fullscreen_space(view: *mut c_void) -> i32;
    #[cfg(target_os = "macos")]
    fn rl_hide_space_menu(view: *mut c_void);
    #[cfg(target_os = "macos")]
    fn rl_window_state(view: *mut c_void) -> u32;
    #[cfg(target_os = "macos")]
    fn rl_hold_frames(held: i32);
}

/// The layout `rl_probe` fills in (`struct rl_caps` in the native code).
#[repr(C)]
struct RawCaps {
    size: u32,
    flags: u32,
    max_width: [u16; 3],
    max_height: [u16; 3],
}

static CAPS: OnceLock<Caps> = OnceLock::new();

/// What this device decodes, probed once per process. On Windows the probe activates the Media
/// Foundation decoders and a D3D11 device and on Linux it loads the GPU's VA-API driver, so
/// [`prefetch_caps`] starts it early on a thread of its own; on macOS it is quick and reads
/// AppKit screens, so it runs on the calling thread.
pub fn caps() -> Caps {
    *CAPS.get_or_init(|| {
        let mut raw = RawCaps {
            size: std::mem::size_of::<RawCaps>() as u32,
            flags: 0,
            max_width: [0; 3],
            max_height: [0; 3],
        };
        // SAFETY: The structure is writable, sized as the native side checks, and not retained.
        let status = unsafe { rl_probe(&mut raw) };
        if status != 0 {
            eprintln!("Decoder probe failed (0x{status:08x}); every mode stays available");
            return Caps::unknown();
        }
        let mut caps = Caps::new(raw.flags);
        for (codec, max) in caps.max.iter_mut().enumerate() {
            *max = (
                u32::from(raw.max_width[codec]),
                u32::from(raw.max_height[codec]),
            );
        }
        caps
    })
}

/// Starts [`caps`] in the background where it is slow, so it overlaps other start-up work.
pub fn prefetch_caps() {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = std::thread::Builder::new()
            .name("decoder-probe".into())
            .spawn(caps);
    }
}

pub use crate::config::settings::Scaling;

pub struct Decoder {
    /// Taken first on drop: the worker uses the window and the native decoder.
    worker: Option<worker::Worker>,
    _window: Window,
    /// The decoder draws the metrics panel and notices over the picture (Windows in SDR, and
    /// Linux). HDR swap chains cannot, and macOS draws them in an AppKit view above the Metal
    /// layer.
    draws_overlay: bool,
    /// Tells decoders apart: a reopened one has not seen the panel's text yet.
    id: u64,
    #[cfg(target_os = "macos")]
    ptr: NonNull<c_void>,
}

#[derive(Clone, Copy, Default)]
pub struct DecodeStats {
    pub submitted: u64,
    pub time: Duration,
    pub waiting: Duration,
    pub samples: u64,
    pub queue_drops: u64,
    /// Decoded pictures a newer one replaced before the display could show them.
    pub replaced: u64,
}

fn next_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// A native pointer handed to the decoding thread.
#[cfg(not(target_os = "linux"))]
struct SendPtr(*mut c_void);
// SAFETY: The pointer is only dereferenced by native code on the thread that receives it.
#[cfg(not(target_os = "linux"))]
unsafe impl Send for SendPtr {}

#[cfg(target_os = "macos")]
struct DecodeHandle(NonNull<c_void>);

// SAFETY: Exactly one worker calls rl_push and owns the VideoToolbox session's mutable
// decode state. The UI uses the retained Metal layer and atomics only, and joins the
// worker before closing the native decoder and releasing its SDL window.
#[cfg(target_os = "macos")]
unsafe impl Send for DecodeHandle {}

#[cfg(target_os = "macos")]
impl worker::Backend for DecodeHandle {
    fn decode(&mut self, bytes: &[u8]) -> i32 {
        let Ok(size) = u32::try_from(bytes.len()) else {
            // Larger than any stream frame: kVTVideoDecoderBadDataErr, one undecodable frame.
            return -12909;
        };
        // SAFETY: The decoder outlives the worker and VideoToolbox receives a copy of this frame.
        unsafe { rl_push(self.0.as_ptr(), bytes.as_ptr(), size, std::ptr::null_mut()) }
    }

    fn classify(&self, status: i32) -> Fault {
        // SAFETY: A pure mapping of a status code.
        Fault::from_class(unsafe { rl_fault_class(status) })
    }

    fn recover(&mut self, fault: Fault) {
        // SAFETY: Only the worker touches the decompression session; the UI joins it first.
        unsafe {
            match fault {
                Fault::Session => rl_reset_session(self.0.as_ptr()),
                _ => rl_flush(self.0.as_ptr()),
            }
        }
    }
}

/// The Media Foundation decoder and its swap chain, opened, used and closed on the worker.
#[cfg(windows)]
struct WindowsDecoder(std::ptr::NonNull<c_void>);

#[cfg(windows)]
impl worker::Backend for WindowsDecoder {
    fn decode(&mut self, bytes: &[u8]) -> i32 {
        let Ok(size) = u32::try_from(bytes.len()) else {
            // E_INVALIDARG: one frame the decoder cannot take.
            return 0x8007_0057_u32 as i32;
        };
        let mut outputs = 0;
        // SAFETY: The decoder belongs to this thread and copies the frame before returning.
        unsafe { rl_decode(self.0.as_ptr(), bytes.as_ptr(), size, &mut outputs) }
    }

    fn classify(&self, status: i32) -> Fault {
        // SAFETY: A pure mapping of a status code.
        Fault::from_class(unsafe { rl_fault_class(status) })
    }

    fn recover(&mut self, _: Fault) {
        // SAFETY: Drops queued input of the decoder this thread owns.
        unsafe { rl_flush(self.0.as_ptr()) };
    }

    fn present(&mut self) -> Result<u32, i32> {
        let mut shown = 0;
        // SAFETY: The decoder belongs to this thread and the counter lives for the call.
        match unsafe { rl_present(self.0.as_ptr(), &mut shown) } {
            0 => Ok(shown),
            status => Err(status),
        }
    }

    fn hdr_metadata(&mut self, fields: Option<&[u16; 12]>) -> i32 {
        let pointer = fields.map_or(std::ptr::null(), |fields| fields.as_ptr());
        // SAFETY: The swap chain belongs to this thread; native code copies the twelve words.
        unsafe { rl_set_hdr_metadata(self.0.as_ptr(), pointer) }
    }

    fn replaced(&self) -> u64 {
        // SAFETY: Reads a counter of the decoder this thread owns.
        unsafe { rl_replaced(self.0.as_ptr()) }
    }

    fn overlay(&mut self, text: &str) -> i32 {
        let Ok(text) = std::ffi::CString::new(text.replace('\0', "\u{fffd}")) else {
            return 0;
        };
        // SAFETY: The swap chain belongs to this thread; native code copies the string.
        unsafe { rl_set_overlay(self.0.as_ptr(), text.as_ptr()) }
    }

    fn wait(&mut self, wake: &worker::Wake, timeout: Duration) {
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: The decoder belongs to this thread and the event outlives the call.
        if unsafe { rl_wait(self.0.as_ptr(), wake.handle(), ms) } != 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[cfg(windows)]
impl Drop for WindowsDecoder {
    fn drop(&mut self) {
        // SAFETY: The unique owner closes the decoder on the thread that opened it.
        unsafe { rl_close(self.0.as_ptr()) };
    }
}

/// While the player's thread waits for the decoding thread, it still answers the messages DXGI
/// sends to the window (a swap chain call can wait for the window's thread). Posted messages
/// stay queued for SDL.
#[cfg(windows)]
fn pump_sent_messages() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_NOREMOVE, PM_QS_SENDMESSAGE,
        PeekMessageW, QS_SENDMESSAGE,
    };
    // SAFETY: No handles are waited on; PeekMessage writes into a local message it may fill.
    unsafe {
        MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 2, QS_SENDMESSAGE, MWMO_INPUTAVAILABLE);
        let mut message = std::mem::zeroed::<MSG>();
        PeekMessageW(
            &mut message,
            std::ptr::null_mut(),
            0,
            0,
            PM_NOREMOVE | PM_QS_SENDMESSAGE,
        );
    }
}

/// Frames queued for the decoding thread before the newest drop and a keyframe is requested.
/// Both decoders take frames in order on that thread (VideoToolbox decodes synchronously
/// too), and frames come straight from the stream's receiving thread, so this queue is all
/// that absorbs a stall of the decoder or the burst after a Wi-Fi pause: at 120 fps eight
/// frames are 67 ms. The newest decoded picture is the one shown, so a deeper queue adds no
/// latency while the decoder keeps up.
const QUEUE: usize = 8;

pub(crate) fn native_view(window: &Window) -> Result<*mut c_void> {
    match window.window_handle()?.as_raw() {
        RawWindowHandle::Win32(w) => Ok(w.hwnd.get() as *mut c_void),
        RawWindowHandle::AppKit(w) => Ok(w.ns_view.as_ptr()),
        _ => anyhow::bail!("Неподдерживаемая видеоповерхность"),
    }
}

/// Readies the stream window for its kind of full screen. With `space` macOS may give it a Space
/// of its own; without, SDL's borderless window is the only full screen it has.
#[cfg(target_os = "macos")]
pub(crate) fn prepare_window(window: &Window, space: bool) -> Result<()> {
    let view = native_view(window)?;
    // SAFETY: SDL owns the AppKit view for the duration of this main-thread call.
    anyhow::ensure!(
        unsafe { rl_prepare_window(view, i32::from(space)) } != 0,
        "Не найдено окно стрима"
    );
    Ok(())
}

/// Whether macOS has the window in a fullscreen Space, or is moving it there.
#[cfg(target_os = "macos")]
pub(crate) fn in_fullscreen_space(window: &Window) -> Result<bool> {
    let view = native_view(window)?;
    // SAFETY: SDL owns the AppKit view for the duration of this main-thread call.
    Ok(unsafe { rl_in_fullscreen_space(view) } != 0)
}

/// The window as macOS and SDL's listener see it, for the viewer's log: without a Mac at hand
/// the log is how a full screen that went wrong is told from one that was never asked for.
#[cfg(target_os = "macos")]
pub(crate) fn window_state(window: &Window) -> String {
    const NAMES: [&str; 11] = [
        "window",
        "SDL listener",
        "listener: in a Space",
        "listener: moving",
        "full-screen style",
        "key",
        "visible",
        "on the active Space",
        "may enter full screen",
        "full screen forbidden",
        "application active",
    ];
    let Ok(view) = native_view(window) else {
        return "no native view".to_owned();
    };
    // SAFETY: SDL owns the AppKit view for the duration of this main-thread call.
    let state = unsafe { rl_window_state(view) };
    let set: Vec<_> = NAMES
        .iter()
        .enumerate()
        .filter(|(bit, _)| state & (1 << bit) != 0)
        .map(|(_, name)| *name)
        .collect();
    if set.is_empty() {
        "no window".to_owned()
    } else {
        set.join(", ")
    }
}

/// Stops presenting frames (`true`) or goes on with the newest one (`false`). The window moves
/// between its Space and the desktop with a picture that stands still; the native side also
/// holds the frames by itself for as long as macOS reports such a move. Main thread only.
#[cfg(target_os = "macos")]
pub(crate) fn hold_frames(held: bool) {
    // SAFETY: The native side keeps its own list of the live decoders and ignores other threads.
    unsafe { rl_hold_frames(i32::from(held)) }
}

/// Hides the menu bar over the window's Space, as SDL does for a Space it entered itself.
#[cfg(target_os = "macos")]
pub(crate) fn hide_space_menu(window: &Window) -> Result<()> {
    let view = native_view(window)?;
    // SAFETY: SDL owns the AppKit view for the duration of this main-thread call.
    unsafe { rl_hide_space_menu(view) };
    Ok(())
}

/// What the decoder is opened for, beyond the stream profile.
#[derive(Clone, Copy, Debug)]
pub struct Output {
    pub vsync: bool,
    pub frame_pacing: bool,
    /// A Mac shows every frame on the display's refresh, one after the other.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub smooth: bool,
    pub software: bool,
    pub scaling: Scaling,
}

impl Decoder {
    pub fn open_with_options(
        window: &Window,
        profile: Profile,
        options: StreamOptions,
        output: Output,
    ) -> Result<Self> {
        #[cfg(not(target_os = "linux"))]
        let view = SendPtr(native_view(window)?);
        let codec = options.video_codec(profile.hevc);
        let codec_id = match codec {
            VideoCodec::H264 => 0,
            VideoCodec::Hevc => 1,
            VideoCodec::Av1 => 2,
        };
        let native_options = codec_id
            | (i32::from(output.software) << 8)
            | (i32::from(options.hdr) << 9)
            | (i32::from(options.chroma_444) << 10)
            | (i32::from(options.full_range) << 11)
            | (i32::from(output.frame_pacing) << 12)
            // Windows creates a tearing swap chain only when V-Sync starts off.
            | (i32::from(output.vsync) << 13)
            | ((output.scaling as i32) << 14);
        let failed =
            |status: i32| anyhow!("Декодер или режим вывода {codec:?} недоступен (0x{status:08x})");
        #[cfg(target_os = "linux")]
        {
            linux::open(window, profile, codec, native_options, output.vsync).map_err(|error| {
                match error {
                    worker::OpenError::Decoder(status) => failed(status),
                    worker::OpenError::Thread(error) => error.into(),
                }
            })
        }
        #[cfg(windows)]
        {
            let (width, height, fps) = (profile.width, profile.height, profile.fps);
            let worker = worker::Worker::spawn(
                codec,
                QUEUE,
                move || {
                    let view = view;
                    let mut decoder = std::ptr::null_mut();
                    // SAFETY: The window outlives the worker (Decoder keeps it and joins the
                    // worker first) and its thread keeps pumping messages while this runs.
                    let status = unsafe {
                        rl_open(view.0, width, height, fps, native_options, &mut decoder)
                    };
                    if status != 0 {
                        return Err(status);
                    }
                    std::ptr::NonNull::new(decoder)
                        .map(WindowsDecoder)
                        .ok_or(0x8000_4003_u32 as i32)
                },
                pump_sent_messages,
            )
            .map_err(|error| match error {
                worker::OpenError::Decoder(status) => failed(status),
                worker::OpenError::Thread(error) => error.into(),
            })?;
            Ok(Self {
                worker: Some(worker),
                _window: window.clone(),
                draws_overlay: !options.hdr,
                id: next_id(),
            })
        }
        #[cfg(target_os = "macos")]
        {
            let mut decoder = std::ptr::null_mut();
            // SAFETY: Window and its native view outlive Decoder, and SDL is called on its creating thread.
            let status = unsafe {
                rl_open(
                    view.0,
                    profile.width,
                    profile.height,
                    profile.fps,
                    native_options,
                    &mut decoder,
                )
            };
            anyhow::ensure!(status == 0, failed(status));
            let ptr = NonNull::new(decoder).ok_or_else(|| anyhow!("Не создан декодер"))?;
            let mode = if output.smooth {
                2
            } else {
                i32::from(output.vsync)
            };
            // SAFETY: The decoder has been created successfully, no frame has been pushed yet and
            // the window lives on this thread.
            let presentation = unsafe { rl_set_presentation(ptr.as_ptr(), mode) };
            eprintln!(
                "macOS presentation: {}",
                match presentation {
                    1 => "display link, the newest frame on each refresh",
                    2 => "display link, every frame in turn (smooth)",
                    3 => "layer vsync (no display link before macOS 14)",
                    _ => "at once",
                }
            );
            // SAFETY: As above; the call only reads whether the decoder built its pipeline.
            let shader = unsafe { rl_output_shader(ptr.as_ptr()) } != 0;
            eprintln!(
                "macOS video output: {}",
                if shader { "Metal shader" } else { "Core Image" }
            );
            let handle = DecodeHandle(ptr);
            let worker = match worker::Worker::spawn(codec, QUEUE, move || Ok(handle), || {}) {
                Ok(worker) => worker,
                Err(error) => {
                    // SAFETY: The worker never started decoding; this is the only owner.
                    unsafe { rl_close(ptr.as_ptr()) };
                    return Err(match error {
                        worker::OpenError::Decoder(status) => failed(status),
                        worker::OpenError::Thread(error) => error.into(),
                    });
                }
            };
            Ok(Self {
                worker: Some(worker),
                _window: window.clone(),
                draws_overlay: false,
                id: next_id(),
                ptr,
            })
        }
    }

    /// Pictures the display confirmed; Windows has no such count for windowed flip swap chains,
    /// and neither has OpenGL.
    pub fn presented(&self) -> Option<u64> {
        #[cfg(target_os = "macos")]
        {
            let mut count = 0;
            // SAFETY: Decoder owns the native object and count remains writable for the duration of the call.
            (unsafe { rl_presented(self.ptr.as_ptr(), &mut count) } == 1).then_some(count)
        }
        #[cfg(not(target_os = "macos"))]
        None
    }

    pub fn set_hdr_metadata(&mut self, metadata: Option<HdrMetadata>) -> Result<()> {
        let fields = metadata.map(HdrMetadata::static_info_fields);
        // No HDR on Linux yet: the probe does not offer it.
        #[cfg(target_os = "linux")]
        let _ = fields;
        #[cfg(windows)]
        self.worker().set_hdr_metadata(fields);
        #[cfg(target_os = "macos")]
        {
            let pointer = fields
                .as_ref()
                .map_or(std::ptr::null(), |fields| fields.as_ptr());
            // SAFETY: The decoder and optional twelve-word array live for the call. Native code copies the fields.
            let status = unsafe { rl_set_hdr_metadata(self.ptr.as_ptr(), pointer) };
            anyhow::ensure!(
                status == 0,
                "Не удалось применить метаданные HDR10 (0x{status:08x})"
            );
        }
        Ok(())
    }

    /// Hands a compressed frame to the decoding thread. A frame the decoder rejects is not an
    /// error: the answer says whether to ask the host for a keyframe or to reopen the decoder.
    pub fn push(&mut self, frame: Vec<u8>) -> Health {
        self.worker_mut().push(frame)
    }

    /// For [`rustylight_app::Stream::set_video_sink`]: frames reach the decoding thread from the
    /// stream's own thread, without waiting for the player's loop.
    pub fn sink(&self) -> impl Fn(Vec<u8>) -> bool + Send + Sync + 'static {
        self.worker().sink()
    }

    /// Tells the stream what this decoder does, for the host's view of the client.
    pub fn report_to(&self, report: rustylight_app::DecoderReport) {
        self.worker().report_to(report);
    }

    /// Video frames and bytes received since the last call, however they arrived.
    pub fn take_received(&self) -> (u64, u64) {
        self.worker().take_received()
    }

    fn worker(&self) -> &worker::Worker {
        self.worker.as_ref().expect("decoder worker exists")
    }

    /// Whether the decoder draws the metrics panel and notices (see `set_overlay`).
    pub fn draws_overlay(&self) -> bool {
        self.draws_overlay
    }

    /// Different for every decoder opened in this process.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The panel's text, drawn over the picture by the decoder; empty hides it.
    pub fn set_overlay(&self, text: &str) {
        #[cfg(not(target_os = "macos"))]
        if self.draws_overlay {
            self.worker().set_overlay(text.to_owned());
        }
        #[cfg(target_os = "macos")]
        let _ = text;
    }

    fn worker_mut(&mut self) -> &mut worker::Worker {
        self.worker.as_mut().expect("decoder worker exists")
    }

    /// Faults the decoding thread or the renderer found; call it once per loop pass.
    pub fn health(&mut self) -> Health {
        let health = self.worker_mut().health(Instant::now());
        if health != Health::Ok {
            return health;
        }
        #[cfg(target_os = "macos")]
        // SAFETY: This query reads the retained renderer's atomic failure flag.
        if unsafe { rl_render_failed(self.ptr.as_ptr()) } != 0 {
            return Health::Reopen("Ошибка вывода видео через Metal".into());
        }
        Health::Ok
    }

    pub fn stats(&self) -> DecodeStats {
        let (stats, queue_drops) = self.worker().stats();
        #[cfg(target_os = "macos")]
        // SAFETY: The atomic counter is valid until the native decoder is closed.
        let submitted = u64::from(unsafe { rl_submitted(self.ptr.as_ptr()) });
        #[cfg(not(target_os = "macos"))]
        let submitted = stats.shown;
        DecodeStats {
            submitted,
            time: stats.time,
            waiting: stats.waiting,
            samples: stats.samples,
            queue_drops,
            replaced: stats.replaced,
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // The worker goes first: it is the only one decoding, and on Windows and Linux it
        // closes the decoder on its own thread.
        drop(self.worker.take());
        #[cfg(target_os = "macos")]
        // SAFETY: This instance is the unique owner returned by rl_open and no callbacks access it after rl_close.
        unsafe {
            rl_close(self.ptr.as_ptr())
        };
    }
}
