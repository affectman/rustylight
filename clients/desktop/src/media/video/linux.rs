//! The Linux decoder (`native/linux.cpp`) and the OpenGL ES surface it draws on. SDL makes the
//! context on the player's thread; the decoding thread takes it over and keeps it until the end.
use super::{Fault, next_id, rl_close, rl_fault_class, rl_flush, rl_open, worker};
use panel::Panel;
use rustylight_app::{Profile, VideoCodec};
use sdl2::{sys, video::Window};
use std::{ffi::c_void, ptr::NonNull};

mod panel;

unsafe extern "C" {
    fn rl_decode(p: *mut c_void, data: *const u8, len: u32, outputs: *mut u32) -> i32;
    fn rl_draw(p: *mut c_void, width: i32, height: i32, pictures: *mut u32) -> i32;
    fn rl_set_panel(p: *mut c_void, pixels: *const u8, width: i32, height: i32) -> i32;
    fn rl_replaced(p: *mut c_void) -> u64;
}

/// `RL_RENDERER` of the native code: no context, or none that can draw.
const RENDERER: i32 = 0x4c03;

/// Asks SDL for a window OpenGL ES 3 can draw on. EGL on X11 too: only it takes the pictures of
/// VA-API without a copy. Before the window is built.
pub(crate) fn prepare(video: &sdl2::VideoSubsystem) {
    sdl2::hint::set("SDL_VIDEO_X11_FORCE_EGL", "1");
    let attributes = video.gl_attr();
    attributes.set_context_profile(sdl2::video::GLProfile::GLES);
    attributes.set_context_version(3, 0);
    attributes.set_double_buffer(true);
    attributes.set_depth_size(0);
    attributes.set_stencil_size(0);
}

/// A GL context on the stream's window.
struct Surface {
    window: *mut sys::SDL_Window,
    context: sys::SDL_GLContext,
}

// SAFETY: One thread at a time has the context: the one that made it releases it before the
// value moves to the decoding thread. SDL starts Xlib for several threads by itself, and
// `Decoder` keeps the window until that thread has ended.
unsafe impl Send for Surface {}

impl Surface {
    fn new(window: &Window) -> Result<Self, String> {
        let window = window.raw();
        // SAFETY: The window is live and was built for OpenGL; this is its own thread.
        let context = unsafe { sys::SDL_GL_CreateContext(window) };
        if context.is_null() {
            return Err(sdl2::get_error());
        }
        // SAFETY: Releases the context SDL made current for this thread.
        unsafe { sys::SDL_GL_MakeCurrent(window, std::ptr::null_mut()) };
        Ok(Self { window, context })
    }

    /// Makes the context current for the calling thread.
    fn attach(&self, vsync: bool) -> Result<(), String> {
        // SAFETY: The context belongs to this window and no other thread has it.
        if unsafe { sys::SDL_GL_MakeCurrent(self.window, self.context) } != 0 {
            return Err(sdl2::get_error());
        }
        // SAFETY: A context is current. Without an answer to the interval the driver's stays.
        unsafe { sys::SDL_GL_SetSwapInterval(i32::from(vsync)) };
        Ok(())
    }

    fn size(&self) -> (i32, i32) {
        let (mut width, mut height) = (0, 0);
        // SAFETY: Reads the size of a live window into two locals.
        unsafe { sys::SDL_GL_GetDrawableSize(self.window, &mut width, &mut height) };
        (width, height)
    }

    fn swap(&self) {
        // SAFETY: The context is current on the calling thread.
        unsafe { sys::SDL_GL_SwapWindow(self.window) };
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: The owner of the context is the only one that uses it; the window is live.
        unsafe {
            sys::SDL_GL_MakeCurrent(self.window, std::ptr::null_mut());
            sys::SDL_GL_DeleteContext(self.context);
        }
    }
}

/// Dropped in this order: the native decoder needs the context to free its textures.
struct LinuxDecoder {
    native: Native,
    panel: Panel,
    surface: Surface,
}

struct Native(NonNull<c_void>);

impl Drop for Native {
    fn drop(&mut self) {
        // SAFETY: The unique owner closes the decoder on the thread that opened it.
        unsafe { rl_close(self.0.as_ptr()) };
    }
}

impl worker::Backend for LinuxDecoder {
    fn decode(&mut self, bytes: &[u8]) -> i32 {
        let Ok(size) = u32::try_from(bytes.len()) else {
            // One frame the decoder cannot take.
            return -1;
        };
        let mut outputs = 0;
        // SAFETY: The decoder belongs to this thread and copies the frame before returning.
        unsafe { rl_decode(self.native.0.as_ptr(), bytes.as_ptr(), size, &mut outputs) }
    }

    fn classify(&self, status: i32) -> Fault {
        // SAFETY: A pure mapping of a status code.
        Fault::from_class(unsafe { rl_fault_class(status) })
    }

    fn recover(&mut self, _: Fault) {
        // SAFETY: Drops queued input of the decoder this thread owns.
        unsafe { rl_flush(self.native.0.as_ptr()) };
    }

    fn present(&mut self) -> Result<u32, i32> {
        let decoder = self.native.0.as_ptr();
        if let Some(picture) = self.panel.take() {
            let pixels = if picture.pixels.is_empty() {
                std::ptr::null()
            } else {
                picture.pixels.as_ptr()
            };
            // SAFETY: The buffer holds width × height RGBA pixels and is copied by the call.
            let status = unsafe {
                rl_set_panel(decoder, pixels, picture.width as i32, picture.height as i32)
            };
            if status != 0 {
                eprintln!("Metrics panel not drawn (0x{status:08x})");
            }
        }
        let (width, height) = self.surface.size();
        let mut pictures = 0;
        // SAFETY: The decoder and the current context belong to this thread.
        match unsafe { rl_draw(decoder, width, height, &mut pictures) } {
            0 => Ok(0),
            1 => {
                self.surface.swap();
                Ok(pictures)
            }
            status => Err(status),
        }
    }

    fn overlay(&mut self, text: &str) -> i32 {
        self.panel.set(text, self.surface.size());
        1
    }

    fn replaced(&self) -> u64 {
        // SAFETY: Reads a counter of the decoder this thread owns.
        unsafe { rl_replaced(self.native.0.as_ptr()) }
    }
}

/// What the decoder has to be on the thread it is opened on.
pub(super) fn open(
    window: &Window,
    profile: Profile,
    codec: VideoCodec,
    options: i32,
    vsync: bool,
) -> Result<super::Decoder, worker::OpenError> {
    let surface = Surface::new(window).map_err(|error| {
        eprintln!("No OpenGL ES context for the stream: {error}");
        worker::OpenError::Decoder(RENDERER)
    })?;
    let worker = worker::Worker::spawn(
        codec,
        super::QUEUE,
        move || {
            surface.attach(vsync).map_err(|error| {
                eprintln!("The OpenGL ES context cannot be used: {error}");
                RENDERER
            })?;
            let mut decoder = std::ptr::null_mut();
            // SAFETY: The context is current on this thread, and the out pointer is writable.
            let status = unsafe {
                rl_open(
                    std::ptr::null_mut(),
                    profile.width,
                    profile.height,
                    profile.fps,
                    options,
                    &mut decoder,
                )
            };
            if status != 0 {
                return Err(status);
            }
            Ok(LinuxDecoder {
                native: NonNull::new(decoder).map(Native).ok_or(RENDERER)?,
                panel: Panel::start(),
                surface,
            })
        },
        || {},
    )?;
    Ok(super::Decoder {
        worker: Some(worker),
        _window: window.clone(),
        draws_overlay: true,
        id: next_id(),
    })
}
