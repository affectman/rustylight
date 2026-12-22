//! The webOS app: SDL2-webOS window, Slint launcher, sessions through NDL.
mod host;
mod keys;
mod log_file;
mod ndl;
mod platform;
mod session;

use anyhow::{Context, Result, anyhow};
use platform::{Gl, Shell, TvPlatform};
use rustylight_tv::{Store, TvCaps, TvFront, remote::RemoteKey, session::Leave};
use sdl2::event::{Event as SdlEvent, WindowEvent as SdlWindowEvent};
use slint::platform::{PointerEventButton, WindowEvent};
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, atomic::AtomicU64},
    time::{Duration, Instant},
};

/// The app id of `appinfo.json`; NDL registers the app under it.
pub const APP_ID: &str = "dev.rustylight.client";

pub struct App {
    store: Arc<Store>,
    generation: Arc<AtomicU64>,
    media: Option<ndl::NdlMedia>,
    media_error: Option<String>,
    controllers: sdl2::GameControllerSubsystem,
    /// Controllers opened for the launcher's navigation.
    launcher_pads: Vec<sdl2::controller::GameController>,
    gl: Rc<Gl>,
    scale: f32,
    pointer: (i32, i32),
    session: Option<session::Active>,
    quit: bool,
}

thread_local! {
    static APP: RefCell<Option<Rc<RefCell<App>>>> = const { RefCell::new(None) };
}

/// Runs `f` with the app, on the UI thread, outside an SDL event (a job or a callback).
pub fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    let app = APP.with(|slot| slot.borrow().clone())?;
    let mut app = app.try_borrow_mut().ok()?;
    Some(f(&mut app))
}

/// Where the app keeps its files: `RUSTYLIGHT_DATA_DIR`, else `$HOME/rustylight`, else next to
/// the binary. Which of them survives an update in Developer Mode is checked on the TV.
fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("RUSTYLIGHT_DATA_DIR") {
        return dir.into();
    }
    if let Some(home) = std::env::var_os("HOME").filter(|home| home != "/" && !home.is_empty()) {
        return PathBuf::from(home).join("rustylight");
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("data")))
        .unwrap_or_else(|| PathBuf::from("/tmp/rustylight"))
}

fn hints() {
    for (name, value) in [
        // The app handles Back itself: launcher pages, the session menu.
        ("SDL_WEBOS_ACCESS_POLICY_KEYS_BACK", "true"),
        // Controllers drive the app, not the TV's navigation and volume (webOS 8.3+).
        ("SDL_WEBOS_CLOUDGAME_ACTIVE", "false"),
        // The View button does not open the LG Gaming Portal over the app (webOS 26).
        ("SDL_WEBOS_ACCESS_POLICY_KEYACTION_LAUNCH_APP", "false"),
        ("SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS", "1"),
    ] {
        sdl2::hint::set(name, value);
    }
}

pub fn run() -> Result<()> {
    let store = Arc::new(Store::open(data_dir())?);
    log_file::install(&store.path("rustylight.log"));
    log::info!(
        "Rustylight {} for webOS, data in {}",
        env!("CARGO_PKG_VERSION"),
        store.dir().display()
    );
    hints();
    let sdl = sdl2::init().map_err(|error| anyhow!("SDL: {error}"))?;
    let video = sdl.video().map_err(|error| anyhow!("SDL video: {error}"))?;
    let controllers = sdl
        .game_controller()
        .map_err(|error| anyhow!("SDL controllers: {error}"))?;
    let gl = Gl::open(video.clone())?;
    let (width, height) = gl.size();
    // The launcher is laid out for about 960 × 540 logical pixels on a TV.
    let scale = (height as f32 / 540.).max(1.);
    log::info!("Window {width}x{height}, scale {scale}");

    let (media, media_error) = match ndl::NdlMedia::open(APP_ID) {
        Ok(media) => (Some(media), None),
        Err(error) => {
            log::error!("NDL: {error:#}");
            (None, Some(format!("{error:#}")))
        }
    };
    let caps = TvCaps {
        codecs: ndl::NdlMedia::codecs(),
        hdr: true,
        audio: vec![2],
        panel: panel_resolution().unwrap_or((width, height)),
        platform: os_name(),
    };

    let platform = TvPlatform::new(sdl, gl.clone(), scale)?;
    let slot = platform.shell_slot();
    slint::platform::set_platform(Box::new(platform))
        .map_err(|error| anyhow!("Slint platform: {error}"))?;

    let generation = Arc::new(AtomicU64::new(0));
    let app = Rc::new(RefCell::new(App {
        store: store.clone(),
        generation: generation.clone(),
        media,
        media_error,
        controllers,
        launcher_pads: vec![],
        gl,
        scale,
        pointer: (0, 0),
        session: None,
        quit: false,
    }));
    APP.with(|slot| *slot.borrow_mut() = Some(app.clone()));
    *slot.borrow_mut() = Some(Box::new(AppShell(app)));

    let text_input = video.text_input();
    rustylight_launcher::on_text_entry(move |focused| {
        if focused {
            text_input.start();
        } else {
            text_input.stop();
        }
    });

    let prefs = rustylight_tv::store::PREFS;
    let language = store
        .read(prefs)
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<rustylight_launcher::Prefs>(&bytes).ok())
        .map(|prefs| prefs.language)
        .unwrap_or_default();
    rustylight_launcher::locale::set_current(language);

    let front = TvFront::new(store.clone(), caps.clone());
    rustylight_launcher::run(rustylight_launcher::Config {
        host: Box::new(host::TvHost {
            store,
            generation,
            seen: 0,
            codecs: caps.codecs,
            notice: None,
        }),
        front: Box::new(front),
        controller: None,
        discover: Arc::new(|| rustylight_app::discover_hosts(Duration::from_secs(4))),
    })
    .context("Лаунчер завершился с ошибкой")
}

fn panel_resolution() -> Option<(u32, u32)> {
    let (mut width, mut height) = (0, 0);
    // SAFETY: SDL-webOS writes two ints; SDL is initialised.
    let known = unsafe { sdl_webos::SDL_webOSGetPanelResolution(&mut width, &mut height) };
    (known != sdl2::sys::SDL_bool::SDL_FALSE && width > 0 && height > 0)
        .then(|| (width.unsigned_abs(), height.unsigned_abs()))
}

/// "webOS 23 (8.0.0)"-like text from the TV's own description, if it has one.
fn os_name() -> String {
    let info = std::fs::read_to_string("/var/run/nyx/os_info.json").unwrap_or_default();
    let value: serde_json::Value = serde_json::from_str(&info).unwrap_or_default();
    let release = value["webos_release"].as_str().unwrap_or_default();
    if release.is_empty() {
        "LG webOS".into()
    } else {
        format!("LG webOS {release}")
    }
}

/// The webOS additions of SDL2-webOS that the `sdl2` crate does not declare.
mod sdl_webos {
    use sdl2::sys::SDL_bool;
    use std::ffi::c_int;
    unsafe extern "C" {
        pub fn SDL_webOSGetPanelResolution(width: *mut c_int, height: *mut c_int) -> SDL_bool;
    }
}

struct AppShell(Rc<RefCell<App>>);

impl Shell for AppShell {
    fn event(&mut self, event: SdlEvent, surface: Option<&slint::Window>) {
        let Ok(mut app) = self.0.try_borrow_mut() else {
            return;
        };
        app.event(event, surface);
    }

    fn tick(&mut self, now: Instant) -> Option<Duration> {
        let Ok(mut app) = self.0.try_borrow_mut() else {
            return Some(Duration::from_millis(16));
        };
        app.tick(now)
    }

    fn quit(&self) -> bool {
        self.0.try_borrow().is_ok_and(|app| app.quit)
    }
}

impl App {
    fn tick(&mut self, now: Instant) -> Option<Duration> {
        let active = self.session.as_mut()?;
        let media = self.media.as_mut()?;
        if let Some(outcome) = active.tick(media, now) {
            let active = self.session.take()?;
            let (game, auto_end) = (active.app(), active.auto_end_app());
            active.close();
            session::wrap_up(self, outcome, game, auto_end);
            return None;
        }
        // The remote's cursor glides and the overlay counts down between events.
        Some(Duration::from_millis(16))
    }

    fn leave(&mut self, leave: Leave) {
        let (Some(active), Some(media)) = (self.session.take(), self.media.as_mut()) else {
            return;
        };
        let (game, auto_end) = (active.app(), active.auto_end_app());
        let outcome = active.leave(media, leave);
        session::wrap_up(self, outcome, game, auto_end);
    }

    fn event(&mut self, event: SdlEvent, surface: Option<&slint::Window>) {
        match &event {
            SdlEvent::Quit { .. } | SdlEvent::AppTerminating { .. } => {
                self.leave(Leave::Session);
                self.quit = true;
                return;
            }
            SdlEvent::ControllerDeviceAdded { which, .. } => self.open_pad(*which),
            // `which` is the instance id here; an unplugged pad's handle is closed, not kept.
            SdlEvent::ControllerDeviceRemoved { which, .. } => {
                self.launcher_pads.retain(|pad| pad.instance_id() != *which);
            }
            _ => {}
        }
        if let Some(active) = self.session.as_mut() {
            let area = self.gl.size();
            if let Some(leave) = active.event(event, area) {
                self.leave(leave);
            }
            return;
        }
        if let Some(window) = surface {
            self.launcher_event(event, window);
        }
    }

    fn open_pad(&mut self, index: u32) {
        match self.controllers.open(index) {
            Ok(pad) => self.launcher_pads.push(pad),
            Err(error) => log::warn!("Controller {index} not opened: {error}"),
        }
    }

    /// The launcher's input: the remote and a keyboard as Slint keys, the pointer as Slint's,
    /// controllers as launcher commands.
    fn launcher_event(&mut self, event: SdlEvent, window: &slint::Window) {
        let position = |x: i32, y: i32| platform::logical(x, y, self.scale);
        match event {
            SdlEvent::KeyDown {
                keycode: Some(code),
                repeat,
                ..
            } => {
                match keys::remote(code) {
                    Some(RemoteKey::Back) if !repeat => {
                        if !rustylight_launcher::back() {
                            self.quit = true;
                        }
                        return;
                    }
                    Some(RemoteKey::Back) => return,
                    Some(
                        key @ (RemoteKey::Red
                        | RemoteKey::Green
                        | RemoteKey::Yellow
                        | RemoteKey::Blue),
                    ) => {
                        if !repeat && let Some(command) = key.command() {
                            rustylight_launcher::controller(command);
                        }
                        return;
                    }
                    _ => {}
                }
                match keys::webos(code) {
                    Some(keys::WebosKey::Exit) => self.quit = true,
                    Some(keys::WebosKey::CursorHidden) => {
                        window.dispatch_event(WindowEvent::PointerExited)
                    }
                    Some(_) => {}
                    None => {
                        if let Some(text) = keys::slint_key(code) {
                            window.dispatch_event(if repeat {
                                WindowEvent::KeyPressRepeated { text }
                            } else {
                                WindowEvent::KeyPressed { text }
                            });
                        }
                    }
                }
            }
            SdlEvent::KeyUp {
                keycode: Some(code),
                ..
            } => {
                if keys::webos(code).is_none()
                    && let Some(text) = keys::slint_key(code)
                {
                    window.dispatch_event(WindowEvent::KeyReleased { text });
                }
            }
            SdlEvent::TextInput { text, .. } => {
                for character in text.chars() {
                    let text: slint::SharedString = character.to_string().into();
                    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                    window.dispatch_event(WindowEvent::KeyReleased { text });
                }
            }
            SdlEvent::MouseMotion { x, y, .. } => {
                self.pointer = (x, y);
                window.dispatch_event(WindowEvent::PointerMoved {
                    position: position(x, y),
                });
            }
            SdlEvent::MouseButtonDown {
                mouse_btn, x, y, ..
            }
            | SdlEvent::MouseButtonUp {
                mouse_btn, x, y, ..
            } => {
                let button = match mouse_btn {
                    sdl2::mouse::MouseButton::Left => PointerEventButton::Left,
                    sdl2::mouse::MouseButton::Right => PointerEventButton::Right,
                    sdl2::mouse::MouseButton::Middle => PointerEventButton::Middle,
                    _ => PointerEventButton::Other,
                };
                let position = position(x, y);
                window.dispatch_event(if matches!(event, SdlEvent::MouseButtonDown { .. }) {
                    WindowEvent::PointerPressed { position, button }
                } else {
                    WindowEvent::PointerReleased { position, button }
                });
            }
            SdlEvent::MouseWheel { x, y, .. } => {
                window.dispatch_event(WindowEvent::PointerScrolled {
                    position: position(self.pointer.0, self.pointer.1),
                    delta_x: x as f32 * 40.,
                    delta_y: y as f32 * 40.,
                });
            }
            SdlEvent::ControllerButtonDown { button, .. } => {
                if let Some(command) = keys::pad_command(button) {
                    rustylight_launcher::controller(command);
                }
            }
            SdlEvent::Window {
                win_event: SdlWindowEvent::FocusLost,
                ..
            } => window.dispatch_event(WindowEvent::PointerExited),
            _ => {}
        }
    }
}
