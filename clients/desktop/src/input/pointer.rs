//! The host's pointer drawn as this computer's own cursor, and, on a Mac, relative motion that
//! keeps the fractions of a point macOS reports.
//!
//! In the desktop pointer mode the system cursor moves at the screen's own rate, while the one
//! in the picture follows a frame and a round trip later. With the Rustyshine extension the
//! host leaves its pointer out of the picture and sends the shape instead: the window shows
//! that shape as its cursor, one cursor, as smooth as any other on this screen.
use anyhow::{Result, anyhow, ensure};
use rustylight_app::{CursorImage, HostCursor, Stream};
use sdl2::{mouse::MouseUtil, pixels::PixelFormatEnum, surface::Surface, sys};
use std::sync::Arc;

/// What the pointer over the stream window looks like.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Look {
    /// The system's cursor, shown or hidden.
    System(bool),
    /// The host's shape.
    Host(Arc<CursorImage>),
}

/// The host's pointer as this client draws it.
#[derive(Default)]
pub(crate) struct HostPointer {
    /// This stream enabled the extension.
    negotiated: bool,
    /// The latest state from the host.
    state: Option<HostCursor>,
    /// What the host was last told: true while this client draws the pointer.
    told: Option<bool>,
    /// Cursors made from the host's shapes, the current one last.
    cursors: Vec<Native>,
    applied: Option<Applied>,
    /// A cursor could not be made here: the host keeps the pointer in the picture.
    failed: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Applied {
    System(bool),
    Host { id: u32, scale: u32 },
}

impl HostPointer {
    /// Cursors kept for shapes the host switches between: arrow, text beam, hand, resize.
    const KEPT: usize = 8;

    /// Whether this client can draw the host's pointer in the current stream.
    pub(crate) fn available(&self) -> bool {
        self.negotiated && !self.failed
    }

    pub(crate) fn negotiate(&mut self, negotiated: bool) {
        if self.negotiated != negotiated {
            self.negotiated = negotiated;
            self.reset();
        }
    }

    /// A new stream starts with the host drawing the pointer and nothing known of it.
    pub(crate) fn reset(&mut self) {
        self.state = None;
        self.told = None;
    }

    pub(crate) fn update(&mut self, state: HostCursor) {
        self.state = Some(state);
    }

    /// The look while this client draws the pointer. Nothing is shown when the host hides
    /// the pointer, when the picture has it (the host's sign-in screen) or until the host
    /// said what it is.
    pub(crate) fn look(&self) -> Look {
        match &self.state {
            Some(HostCursor {
                visible: true,
                available: true,
                image: Some(image),
            }) => Look::Host(image.clone()),
            _ => Look::System(false),
        }
    }

    /// Tells the host who draws the pointer, once per change.
    pub(crate) fn tell(&mut self, stream: &Stream, client_draws: bool) {
        if self.told == Some(client_draws) {
            return;
        }
        match stream.set_cursor_mode(client_draws) {
            Ok(()) => self.told = Some(client_draws),
            Err(error) => eprintln!("The host was not told who draws the pointer: {error:#}"),
        }
    }

    /// Shows `look`; the host's shape at `scale` window units per host pixel.
    pub(crate) fn apply(&mut self, mouse: &MouseUtil, look: Look, scale: f32) {
        let applied = match &look {
            Look::System(shown) => Applied::System(*shown),
            Look::Host(image) => Applied::Host {
                id: image.id,
                scale: scale.to_bits(),
            },
        };
        if self.applied == Some(applied) {
            return;
        }
        match look {
            Look::System(shown) => {
                // SAFETY: SDL's video subsystem, and with it the default cursor, is up while
                // the window exists.
                unsafe { sys::SDL_SetCursor(sys::SDL_GetDefaultCursor()) };
                mouse.show_cursor(shown);
            }
            Look::Host(image) => {
                let Some(raw) = self.cursor(&image, scale) else {
                    // The host is told on the next pass and draws the pointer again.
                    mouse.show_cursor(false);
                    self.applied = Some(Applied::System(false));
                    return;
                };
                // SAFETY: the cursor stays in `self.cursors` while it is current.
                unsafe { sys::SDL_SetCursor(raw) };
                mouse.show_cursor(true);
            }
        }
        self.applied = Some(applied);
    }

    fn cursor(&mut self, image: &CursorImage, scale: f32) -> Option<*mut sys::SDL_Cursor> {
        if let Some(index) = self
            .cursors
            .iter()
            .position(|cursor| cursor.id == image.id && cursor.scale == scale)
        {
            let cursor = self.cursors.remove(index);
            self.cursors.push(cursor);
        } else {
            match Native::new(image, scale) {
                Ok(cursor) => {
                    if self.cursors.len() >= Self::KEPT {
                        self.cursors.remove(0);
                    }
                    self.cursors.push(cursor);
                }
                Err(error) => {
                    eprintln!("The host's pointer cannot be drawn here: {error:#}");
                    self.failed = true;
                    return None;
                }
            }
        }
        self.cursors.last().map(|cursor| cursor.raw)
    }
}

/// An SDL colour cursor with one of the host's shapes at one scale.
struct Native {
    raw: *mut sys::SDL_Cursor,
    id: u32,
    scale: f32,
}

impl Drop for Native {
    fn drop(&mut self) {
        // SAFETY: `raw` came from SDL_CreateColorCursor and is freed once. When it is the
        // current cursor SDL switches to its default first.
        unsafe { sys::SDL_FreeCursor(self.raw) };
    }
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn rl_cursor_retina(
        cursor: *mut std::ffi::c_void,
        rgba: *const u8,
        width: i32,
        height: i32,
        hot_x: i32,
        hot_y: i32,
        points_per_pixel: f64,
    ) -> i32;
}

impl Native {
    fn new(image: &CursorImage, scale: f32) -> Result<Self> {
        // A Mac sizes the cursor in points and keeps all its pixels for a Retina screen; the
        // other systems take a bitmap at the window's pixels.
        #[cfg(target_os = "macos")]
        let (mut rgba, width, height, hot) = (
            image.rgba.clone(),
            u32::from(image.width),
            u32::from(image.height),
            (i32::from(image.hot_x), i32::from(image.hot_y)),
        );
        #[cfg(not(target_os = "macos"))]
        let (mut rgba, width, height, hot) = scaled(image, scale);
        let surface =
            Surface::from_data(&mut rgba, width, height, width * 4, PixelFormatEnum::RGBA32)
                .map_err(|error| anyhow!(error))?;
        // SAFETY: the surface lives through the call; SDL copies its pixels into the cursor.
        let raw = unsafe { sys::SDL_CreateColorCursor(surface.raw(), hot.0, hot.1) };
        ensure!(
            !raw.is_null(),
            "SDL_CreateColorCursor: {}",
            sdl2::get_error()
        );
        let cursor = Self {
            raw,
            id: image.id,
            scale,
        };
        // SAFETY: `raw` is a live cursor of the bundled SDL's Cocoa driver and the pixels
        // outlive the call. On failure the cursor keeps SDL's size.
        #[cfg(target_os = "macos")]
        if unsafe {
            rl_cursor_retina(
                raw.cast(),
                image.rgba.as_ptr(),
                width as i32,
                height as i32,
                hot.0,
                hot.1,
                f64::from(scale),
            )
        } == 0
        {
            eprintln!("The host's pointer keeps SDL's size on this screen");
        }
        Ok(cursor)
    }
}

/// The shape at `scale`, with its hot spot. Each new pixel averages the part of the shape it
/// covers, with alpha premultiplied: shrinking keeps thin lines, growing keeps sharp edges.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn scaled(image: &CursorImage, scale: f32) -> (Vec<u8>, u32, u32, (i32, i32)) {
    let (w, h) = (usize::from(image.width), usize::from(image.height));
    let size = |n: usize| ((n as f32 * scale).round() as usize).clamp(1, 512);
    let (nw, nh) = (size(w), size(h));
    if (nw, nh) == (w, h) {
        let hot = (i32::from(image.hot_x), i32::from(image.hot_y));
        return (image.rgba.clone(), w as u32, h as u32, hot);
    }
    let hot = |v: u16, n: usize| ((f32::from(v) * scale).round() as i32).clamp(0, n as i32 - 1);
    let hot = (hot(image.hot_x, nw), hot(image.hot_y, nh));
    let (columns, rows) = (spans(w, nw), spans(h, nh));
    let mut out = vec![0u8; nw * nh * 4];
    for (ty, row) in rows.iter().enumerate() {
        for (tx, column) in columns.iter().enumerate() {
            let (mut sum, mut cover) = ([0f32; 4], 0f32);
            for &(sy, wy) in row {
                for &(sx, wx) in column {
                    let weight = wx * wy;
                    let pixel = &image.rgba[(sy * w + sx) * 4..][..4];
                    let alpha = f32::from(pixel[3]) / 255.0 * weight;
                    for channel in 0..3 {
                        sum[channel] += f32::from(pixel[channel]) * alpha;
                    }
                    sum[3] += alpha;
                    cover += weight;
                }
            }
            let target = &mut out[(ty * nw + tx) * 4..][..4];
            if sum[3] > 0.0 {
                for channel in 0..3 {
                    target[channel] = (sum[channel] / sum[3]).round().clamp(0.0, 255.0) as u8;
                }
            }
            target[3] = (sum[3] / cover * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    (out, nw as u32, nh as u32, hot)
}

/// For each of `to` pixels: the pixels of `from` under it and how much of each it covers.
fn spans(from: usize, to: usize) -> Vec<Vec<(usize, f32)>> {
    let step = from as f32 / to as f32;
    (0..to)
        .map(|i| {
            let (start, end) = (i as f32 * step, (i + 1) as f32 * step);
            (start.floor() as usize..(end.ceil() as usize).min(from))
                .map(|j| (j, end.min(j as f32 + 1.0) - start.max(j as f32)))
                .filter(|&(_, weight)| weight > 0.0)
                .collect()
        })
        .collect()
}

/// Relative motion on a Mac: SDL 2 drops the fractions of a point macOS reports, so slow
/// motion was lost and fast motion came in uneven steps. The native side sums the exact deltas.
#[cfg(target_os = "macos")]
pub(crate) mod motion {
    use sdl2::sys;

    unsafe extern "C" {
        fn rl_motion_install(wake: extern "C" fn());
        fn rl_motion_enable(on: i32);
        fn rl_motion_take(dx: *mut i32, dy: *mut i32);
    }

    /// Motion that adds up to a whole point without an SDL event of its own wakes the loop.
    extern "C" fn wake() {
        // SAFETY: a zeroed user event is valid; SDL copies it into its queue.
        unsafe {
            let mut event: sys::SDL_Event = std::mem::zeroed();
            event.type_ = sys::SDL_EventType::SDL_USEREVENT as u32;
            sys::SDL_PushEvent(&mut event);
        }
    }

    /// Starts watching the window's mouse events; idempotent.
    pub(crate) fn install() {
        // SAFETY: called on the main thread, where AppKit delivers the events.
        unsafe { rl_motion_install(wake) }
    }

    /// Relative mode started or ended: the sum starts over.
    pub(crate) fn enable(on: bool) {
        // SAFETY: plain state on the main thread.
        unsafe { rl_motion_enable(i32::from(on)) }
    }

    /// The whole points moved since the last call.
    pub(crate) fn take() -> (i32, i32) {
        let (mut dx, mut dy) = (0, 0);
        // SAFETY: two valid out pointers; main thread.
        unsafe { rl_motion_take(&mut dx, &mut dy) };
        (dx, dy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u16, height: u16, rgba: Vec<u8>) -> CursorImage {
        CursorImage {
            id: 1,
            width,
            height,
            hot_x: width - 1,
            hot_y: 0,
            rgba,
        }
    }

    #[test]
    fn halving_averages_colour_by_coverage_and_alpha() {
        // 2×2: opaque red, transparent, opaque blue, transparent → one pixel.
        let rgba = [255, 0, 0, 255, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0].to_vec();
        let (out, w, h, hot) = scaled(&image(2, 2, rgba), 0.5);
        assert_eq!((w, h, hot), (1, 1, (0, 0)));
        // Half covered, so alpha 128; the colour mixes only the covered pixels.
        assert_eq!(out, [128, 0, 128, 128]);
    }

    #[test]
    fn growing_keeps_pixels_and_moves_the_hot_spot() {
        let rgba = [1, 2, 3, 255, 4, 5, 6, 255].to_vec();
        let (out, w, h, hot) = scaled(&image(2, 1, rgba), 2.0);
        assert_eq!((w, h, hot), (4, 2, (2, 0)));
        assert_eq!(&out[..8], &[1, 2, 3, 255, 1, 2, 3, 255]);
        assert_eq!(&out[8..16], &[4, 5, 6, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn the_same_scale_leaves_the_shape_alone() {
        let rgba = vec![7; 3 * 2 * 4];
        let (out, w, h, hot) = scaled(&image(3, 2, rgba.clone()), 1.0);
        assert_eq!((out, w, h, hot), (rgba, 3, 2, (2, 0)));
    }

    #[test]
    fn spans_cover_every_source_pixel_once() {
        for (from, to) in [(48, 36), (32, 64), (7, 3), (1, 5)] {
            let spans = spans(from, to);
            let mut cover = vec![0f32; from];
            for span in &spans {
                for &(j, weight) in span {
                    cover[j] += weight;
                }
            }
            for (j, total) in cover.into_iter().enumerate() {
                assert!(
                    (total - 1.0).abs() < 1e-3,
                    "{from}→{to}: pixel {j} covered {total}"
                );
            }
        }
    }

    #[test]
    fn the_look_follows_the_host() {
        let mut pointer = HostPointer::default();
        assert_eq!(pointer.look(), Look::System(false), "nothing known yet");
        let shape = Arc::new(image(1, 1, vec![0, 0, 0, 255]));
        pointer.update(HostCursor {
            visible: true,
            available: true,
            image: Some(shape.clone()),
        });
        assert_eq!(pointer.look(), Look::Host(shape.clone()));
        for (visible, available) in [(false, true), (true, false)] {
            pointer.update(HostCursor {
                visible,
                available,
                image: Some(shape.clone()),
            });
            assert_eq!(pointer.look(), Look::System(false));
        }
        pointer.negotiate(true);
        assert!(pointer.available());
        assert_eq!(pointer.look(), Look::System(false), "a new stream forgets");
    }
}
