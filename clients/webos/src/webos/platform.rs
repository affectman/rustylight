//! Slint on SDL2-webOS: one full-screen GLES window that every Slint window draws into, and
//! the event loop of the whole app.
//!
//! winit has no backend for the webOS compositor, which speaks its own shell protocol;
//! SDL2-webOS does. Slint renders with FemtoVG into SDL's GLES context. The launcher and the
//! session overlay are both Slint windows on this one SDL window: the one shown last is drawn,
//! with a transparent background where the TV's video plane should show through.
use anyhow::{Result, anyhow};
use slint::{
    LogicalPosition, PhysicalSize, PlatformError,
    platform::{
        EventLoopProxy, Platform, Renderer, WindowAdapter, WindowEvent,
        femtovg_renderer::{FemtoVGRenderer, OpenGLInterface},
    },
};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ffi::{CStr, c_void},
    num::NonZeroU32,
    rc::{Rc, Weak},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

type Job = Box<dyn FnOnce() + Send>;

/// The SDL window and its GL context, shared by every Slint window.
pub struct Gl {
    pub video: sdl2::VideoSubsystem,
    pub window: sdl2::video::Window,
    context: sdl2::video::GLContext,
}

impl Gl {
    pub fn open(video: sdl2::VideoSubsystem) -> Result<Rc<Self>> {
        let attributes = video.gl_attr();
        attributes.set_context_profile(sdl2::video::GLProfile::GLES);
        attributes.set_context_version(2, 0);
        // The window is transparent over the video plane while a session runs.
        attributes.set_alpha_size(8);
        attributes.set_stencil_size(8);
        let window = video
            .window("Rustylight", 1920, 1080)
            .opengl()
            .fullscreen()
            .build()
            .map_err(|error| anyhow!("SDL window: {error}"))?;
        let context = window
            .gl_create_context()
            .map_err(|error| anyhow!("GL context: {error}"))?;
        window
            .gl_make_current(&context)
            .map_err(|error| anyhow!("GL context: {error}"))?;
        if let Err(error) = video.gl_set_swap_interval(1) {
            log::warn!("No vsync: {error}");
        }
        Ok(Rc::new(Self {
            video,
            window,
            context,
        }))
    }

    pub fn size(&self) -> (u32, u32) {
        self.window.drawable_size()
    }
}

struct GlRef(Rc<Gl>);

// SAFETY: the context is current on the one thread that renders, and the proc addresses come
// from the same SDL GL library the context belongs to.
unsafe impl OpenGLInterface for GlRef {
    fn ensure_current(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.0
            .window
            .gl_make_current(&self.0.context)
            .map_err(Into::into)
    }

    fn swap_buffers(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.0.window.gl_swap_window();
        Ok(())
    }

    fn resize(
        &self,
        _: NonZeroU32,
        _: NonZeroU32,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        Ok(())
    }

    fn get_proc_address(&self, name: &CStr) -> *const c_void {
        name.to_str().map_or(std::ptr::null(), |name| {
            self.0.video.gl_get_proc_address(name).cast()
        })
    }
}

/// One Slint window on the SDL window.
pub struct Surface {
    window: slint::Window,
    renderer: FemtoVGRenderer,
    size: PhysicalSize,
    visible: Cell<bool>,
    /// When it was last shown: the newest visible one is drawn.
    shown: Cell<u64>,
    redraw: Cell<bool>,
}

impl WindowAdapter for Surface {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        self.size
    }

    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }

    fn request_redraw(&self) {
        self.redraw.set(true);
    }

    fn set_visible(&self, visible: bool) -> Result<(), PlatformError> {
        self.visible.set(visible);
        if visible {
            SHOWN.with(|counter| {
                counter.set(counter.get() + 1);
                self.shown.set(counter.get());
            });
        }
        // The window below has to be drawn again once this one is gone.
        DIRTY.with(|dirty| dirty.set(true));
        self.redraw.set(true);
        Ok(())
    }
}

thread_local! {
    static SHOWN: Cell<u64> = const { Cell::new(0) };
    static DIRTY: Cell<bool> = const { Cell::new(false) };
}

/// What the app does with SDL's events and between them; the platform only draws.
pub trait Shell {
    /// One SDL event. `surface` is the Slint window drawn now, to forward the event to.
    fn event(&mut self, event: sdl2::event::Event, surface: Option<&slint::Window>);
    /// Called on every pass of the loop; returns how soon it wants the next one.
    fn tick(&mut self, now: Instant) -> Option<Duration>;
    /// Whether the app is done.
    fn quit(&self) -> bool;
}

pub struct TvPlatform {
    sdl: sdl2::Sdl,
    gl: Rc<Gl>,
    scale: f32,
    surfaces: RefCell<Vec<Weak<Surface>>>,
    jobs: Arc<Mutex<VecDeque<Job>>>,
    wake_event: u32,
    quit: Arc<std::sync::atomic::AtomicBool>,
    shell: Rc<RefCell<Option<Box<dyn Shell>>>>,
}

impl TvPlatform {
    /// `scale` is physical pixels per logical one: 2 on a 1080p UI plane, so the launcher lays
    /// out for 960 × 540 as on other TVs.
    pub fn new(sdl: sdl2::Sdl, gl: Rc<Gl>, scale: f32) -> Result<Self> {
        // SAFETY: registers one user event type; called once on the main thread.
        let wake_event = unsafe { sdl2::sys::SDL_RegisterEvents(1) };
        if wake_event == u32::MAX {
            return Err(anyhow!("SDL has no free user event"));
        }
        Ok(Self {
            sdl,
            gl,
            scale,
            surfaces: RefCell::new(vec![]),
            jobs: Arc::new(Mutex::new(VecDeque::new())),
            wake_event,
            quit: Arc::default(),
            shell: Rc::new(RefCell::new(None)),
        })
    }

    /// Where the app's handler goes once it exists (after the platform is installed).
    pub fn shell_slot(&self) -> Rc<RefCell<Option<Box<dyn Shell>>>> {
        self.shell.clone()
    }

    /// The Slint window drawn now: the visible one shown last.
    fn top(&self) -> Option<Rc<Surface>> {
        let mut surfaces = self.surfaces.borrow_mut();
        surfaces.retain(|surface| surface.strong_count() > 0);
        surfaces
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|surface| surface.visible.get())
            .max_by_key(|surface| surface.shown.get())
    }

    fn run_jobs(&self) {
        loop {
            let job = self.jobs.lock().expect("job queue poisoned").pop_front();
            match job {
                Some(job) => job(),
                None => break,
            }
        }
    }

    fn draw(&self) {
        let Some(top) = self.top() else {
            return;
        };
        let changed = DIRTY.with(|dirty| dirty.replace(false));
        if (top.redraw.replace(false) || changed || top.window.has_active_animations())
            && let Err(error) = top.renderer.render()
        {
            log::warn!("Render failed: {error}");
        }
    }
}

struct Proxy {
    jobs: Arc<Mutex<VecDeque<Job>>>,
    wake_event: u32,
    quit: Arc<std::sync::atomic::AtomicBool>,
}

impl Proxy {
    fn wake(&self) {
        // SAFETY: SDL_PushEvent is thread-safe; the event is a plain registered user event.
        unsafe {
            let mut event: sdl2::sys::SDL_Event = std::mem::zeroed();
            event.type_ = self.wake_event;
            sdl2::sys::SDL_PushEvent(&mut event);
        }
    }
}

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        self.quit.store(true, std::sync::atomic::Ordering::Relaxed);
        self.wake();
        Ok(())
    }

    fn invoke_from_event_loop(&self, event: Job) -> Result<(), slint::EventLoopError> {
        self.jobs
            .lock()
            .map_err(|_| slint::EventLoopError::EventLoopTerminated)?
            .push_back(event);
        self.wake();
        Ok(())
    }
}

impl Platform for TvPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let (width, height) = self.gl.size();
        let renderer = FemtoVGRenderer::new(GlRef(self.gl.clone()))?;
        let surface = Rc::new_cyclic(|me: &Weak<Surface>| Surface {
            window: slint::Window::new(me.clone() as Weak<dyn WindowAdapter>),
            renderer,
            size: PhysicalSize::new(width, height),
            visible: Cell::new(false),
            shown: Cell::new(0),
            redraw: Cell::new(true),
        });
        surface
            .window
            .dispatch_event(WindowEvent::ScaleFactorChanged {
                scale_factor: self.scale,
            });
        surface.window.dispatch_event(WindowEvent::Resized {
            size: surface.size.to_logical(self.scale),
        });
        self.surfaces.borrow_mut().push(Rc::downgrade(&surface));
        Ok(surface)
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy {
            jobs: self.jobs.clone(),
            wake_event: self.wake_event,
            quit: self.quit.clone(),
        }))
    }

    fn run_event_loop(&self) -> Result<(), PlatformError> {
        let mut pump = self.sdl.event_pump().map_err(PlatformError::Other)?;
        self.quit.store(false, std::sync::atomic::Ordering::Relaxed);
        let mut next = Some(Duration::ZERO);
        loop {
            let animating = self
                .top()
                .is_some_and(|top| top.window.has_active_animations());
            let timers = slint::platform::duration_until_next_timer_update();
            let wait = [next, timers, animating.then_some(Duration::from_millis(16))]
                .into_iter()
                .flatten()
                .min()
                .unwrap_or(Duration::from_millis(500))
                .min(Duration::from_millis(500));
            let first = pump.wait_event_timeout(u32::try_from(wait.as_millis()).unwrap_or(500));
            let events: Vec<_> = first.into_iter().chain(pump.poll_iter()).collect();
            for event in events {
                if let sdl2::event::Event::User { type_, .. } = event
                    && type_ == self.wake_event
                {
                    continue;
                }
                let top = self.top();
                if let Some(shell) = self.shell.borrow_mut().as_mut() {
                    shell.event(event, top.as_ref().map(|top| &top.window));
                }
            }
            self.run_jobs();
            slint::platform::update_timers_and_animations();
            next = self
                .shell
                .borrow_mut()
                .as_mut()
                .and_then(|shell| shell.tick(Instant::now()));
            self.draw();
            let done = self.quit.load(std::sync::atomic::Ordering::Relaxed)
                || self
                    .shell
                    .borrow()
                    .as_ref()
                    .is_some_and(|shell| shell.quit());
            if done {
                return Ok(());
            }
        }
    }
}

/// A pointer position on the SDL window as a Slint logical position.
pub fn logical(x: i32, y: i32, scale: f32) -> LogicalPosition {
    LogicalPosition::new(x as f32 / scale, y as f32 / scale)
}
