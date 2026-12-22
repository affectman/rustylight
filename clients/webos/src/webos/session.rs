//! A session in the app's window: the overlay over the video plane, the session menu and the
//! input that goes to the host.
use super::{App, keys, ndl::NdlMedia, with_app};
use rustylight_app::{Client, Event, Input};
use rustylight_launcher::slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use rustylight_player_kit::{PadOptions, Pads, keyboard};
use rustylight_tv::{
    TvSettings,
    remote::{RemoteCursor, RemoteKey},
    session::{Leave, Outcome, Phase, Plan, Session, finish},
    store::PROFILE,
};
use sdl2::{event::Event as SdlEvent, keyboard::Keycode};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

slint::include_modules!();

/// What the session menu offers, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Continue,
    Disconnect,
    EndGame,
    /// Only where the host lets this TV put its computer to sleep.
    Sleep,
    RemoteCursor,
    Metrics,
    Escape,
}

fn choices(offers_sleep: bool) -> Vec<Choice> {
    let mut choices = vec![Choice::Continue, Choice::Disconnect, Choice::EndGame];
    if offers_sleep {
        choices.push(Choice::Sleep);
    }
    choices.extend([Choice::RemoteCursor, Choice::Metrics, Choice::Escape]);
    choices
}

/// Clicks in the overlay, read after the event that caused them: the overlay's callbacks run
/// while the app is borrowed.
#[derive(Default)]
struct Clicks {
    chosen: Option<usize>,
    hovered: Option<usize>,
}

pub struct Active {
    session: Session,
    overlay: StreamOverlay,
    clicks: Rc<RefCell<Clicks>>,
    pads: Option<Pads>,
    cursor: RemoteCursor,
    settings: TvSettings,
    choices: Vec<Choice>,
    menu: Option<usize>,
    origin: Instant,
    notice_until: Option<Instant>,
    streaming: bool,
    frames: (Instant, u64),
}

/// Starts a session the launcher's worker prepared. Runs on the UI thread.
pub fn start(client: Client, plan: Plan, settings: TvSettings) {
    with_app(|app| {
        if app.session.is_some() {
            log::warn!("A session is already running; the new one is dropped");
            return;
        }
        if app.media.is_none() {
            let message = app
                .media_error
                .clone()
                .unwrap_or_else(|| "Видеодекодер недоступен".into());
            rustylight_launcher::session_ended(Some(message));
            return;
        }
        match Active::begin(app, &client, plan, settings) {
            Ok(active) => app.session = Some(active),
            Err(error) => {
                rustylight_launcher::session_ended(Some(rustylight_app::user_error(&error)))
            }
        }
    });
}

impl Active {
    fn begin(app: &App, client: &Client, plan: Plan, settings: TvSettings) -> anyhow::Result<Self> {
        let height = plan.agreed.profile.height;
        let session = Session::begin(client, plan)?;
        let overlay = StreamOverlay::new()?;
        let clicks = Rc::new(RefCell::new(Clicks::default()));
        {
            let clicks = clicks.clone();
            overlay.on_menu_chosen(move |index| {
                clicks.borrow_mut().chosen = usize::try_from(index).ok();
            });
        }
        {
            let clicks = clicks.clone();
            overlay.on_menu_hover(move |index| {
                clicks.borrow_mut().hovered = usize::try_from(index).ok();
            });
        }
        overlay.set_busy(true);
        overlay.set_notice(language_text("Подключение…").into());
        overlay.show()?;
        let pads = match Pads::new(app.controllers.clone(), PadOptions::default()) {
            Ok(pads) => Some(pads),
            Err(error) => {
                log::warn!("Controllers unavailable: {error:#}");
                None
            }
        };
        Ok(Self {
            session,
            overlay,
            clicks,
            pads,
            cursor: RemoteCursor::for_height(height),
            settings,
            choices: choices(client.offers_sleep()),
            menu: None,
            origin: Instant::now(),
            notice_until: None,
            streaming: false,
            frames: (Instant::now(), 0),
        })
    }

    fn ms(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn send(&self, input: Input) {
        self.session.send(input);
    }

    /// One pass of the loop; `Some` when the session is over.
    pub fn tick(&mut self, media: &mut NdlMedia, now: Instant) -> Option<Outcome> {
        if NdlMedia::take_released() {
            log::warn!("The TV took the decoder away; the session ends");
            // Without the decoder the picture stays black for good: end the session and say why.
            return Some(self.session.abort(
                media,
                "Телевизор забрал видеодекодер у приложения. Сеанс завершён.",
            ));
        }
        let pads = &mut self.pads;
        let outcome = self
            .session
            .tick(media, now, &mut |event| feedback(pads, event));
        if outcome.is_some() {
            return outcome;
        }
        if !self.streaming && *self.session.phase() == Phase::Streaming {
            self.streaming = true;
            self.overlay.set_busy(false);
            self.overlay.set_notice(SharedString::new());
            if let (Some(pads), Some(client)) = (self.pads.as_mut(), self.session.client())
                && let Err(error) = pads.announce_all(client)
            {
                log::warn!("Controllers not announced: {error:#}");
            }
        }
        if let Phase::Recovering { until, .. } = self.session.phase() {
            self.streaming = false;
            let left = until.saturating_duration_since(now).as_secs();
            let notice = format!("Восстанавливаем соединение… {left} с");
            self.overlay.set_notice(
                rustylight_launcher::locale::current()
                    .message(&notice)
                    .into(),
            );
        }
        if let Some(notice) = self.session.take_notice() {
            self.overlay.set_notice(language_text(&notice).into());
            self.notice_until = Some(now + Duration::from_secs(3));
        }
        if self.notice_until.is_some_and(|until| now >= until) {
            self.notice_until = None;
            if self.streaming {
                self.overlay.set_notice(SharedString::new());
            }
        }
        let (inputs, _) = self.cursor.tick(self.ms());
        for input in inputs {
            self.send(input);
        }
        if let (Some(pads), Some(client)) = (self.pads.as_mut(), self.session.client()) {
            if let Err(error) = pads.tick_battery(client) {
                log::debug!("Controller battery: {error:#}");
            }
            if let Err(error) = pads.tick_mouse(client) {
                log::debug!("Controller mouse: {error:#}");
            }
        }
        self.metrics(media, now);
        None
    }

    fn metrics(&mut self, media: &NdlMedia, now: Instant) {
        if !self.settings.show_metrics {
            if !self.overlay.get_metrics().is_empty() {
                self.overlay.set_metrics(SharedString::new());
            }
            return;
        }
        let elapsed = now.duration_since(self.frames.0);
        if elapsed < Duration::from_secs(1) {
            return;
        }
        let frames = media.frames();
        let rate = (frames.saturating_sub(self.frames.1)) as f64 / elapsed.as_secs_f64();
        self.frames = (now, frames);
        let agreed = &self.session.plan().agreed;
        self.overlay.set_metrics(
            format!(
                "{:?} {}x{} @ {} Hz\nNDL: {rate:.1} fps",
                agreed.codec, agreed.profile.width, agreed.profile.height, agreed.profile.fps
            )
            .into(),
        );
    }

    /// An SDL event while the session runs. `Some` when the user leaves.
    pub fn event(&mut self, event: SdlEvent, area: (u32, u32)) -> Option<Leave> {
        let leave = match &event {
            SdlEvent::KeyDown {
                keycode: Some(code),
                repeat,
                scancode,
                ..
            } => self.key(*code, *scancode, true, *repeat),
            SdlEvent::KeyUp {
                keycode: Some(code),
                scancode,
                ..
            } => self.key(*code, *scancode, false, false),
            _ if self.menu.is_some() => {
                self.forward_to_overlay(&event);
                None
            }
            SdlEvent::MouseMotion { x, y, .. } => {
                let stream = self.stream_size();
                if let Some(input) = keyboard::VideoArea::fit(area, stream)
                    .and_then(|video| video.absolute(*x, *y, true))
                {
                    self.send(input);
                }
                None
            }
            SdlEvent::MouseButtonDown { mouse_btn, .. }
            | SdlEvent::MouseButtonUp { mouse_btn, .. } => {
                if let Some(button) = keyboard::mouse(*mouse_btn) {
                    self.send(Input::MouseButton {
                        button,
                        down: matches!(event, SdlEvent::MouseButtonDown { .. }),
                    });
                }
                None
            }
            SdlEvent::MouseWheel { y, .. } => {
                self.send(Input::Scroll(keyboard::short(y * 120)));
                None
            }
            SdlEvent::AppWillEnterBackground { .. } => Some(Leave::Session),
            _ => {
                self.controller(event);
                None
            }
        };
        self.apply_clicks().or(leave)
    }

    fn stream_size(&self) -> (u32, u32) {
        let profile = self.session.plan().agreed.profile;
        (profile.width, profile.height)
    }

    fn controller(&mut self, event: SdlEvent) {
        let (Some(pads), Some(client)) = (self.pads.as_mut(), self.session.client()) else {
            return;
        };
        let result = match event {
            SdlEvent::ControllerDeviceAdded { which, .. } => pads.added(client, which),
            SdlEvent::ControllerDeviceRemoved { which, .. } => pads.removed(client, which),
            SdlEvent::ControllerAxisMotion { which, .. } => {
                if let Some(input) = pads.state(which) {
                    self.session.send(input);
                }
                Ok(())
            }
            SdlEvent::ControllerButtonDown { which, button, .. } => {
                pads.button(client, which, button, true)
            }
            SdlEvent::ControllerButtonUp { which, button, .. } => {
                pads.button(client, which, button, false)
            }
            _ => Ok(()),
        };
        if let Err(error) = result {
            log::debug!("Controller event: {error:#}");
        }
    }

    /// A key: the remote's, or a keyboard's. `Some` when the user leaves.
    fn key(
        &mut self,
        code: Keycode,
        scancode: Option<sdl2::keyboard::Scancode>,
        down: bool,
        repeat: bool,
    ) -> Option<Leave> {
        let remote = keys::remote(code);
        if remote == Some(RemoteKey::Back) || code == Keycode::ESCAPE && self.menu.is_some() {
            if down && !repeat {
                self.toggle_menu();
            }
            return None;
        }
        if let Some(index) = self.menu {
            if !down {
                return None;
            }
            let last = self.choices.len() - 1;
            match remote {
                Some(RemoteKey::Up) => self.set_menu(index.saturating_sub(1)),
                Some(RemoteKey::Down) => self.set_menu((index + 1).min(last)),
                Some(RemoteKey::Ok) if !repeat => return self.choose(index),
                _ => {}
            }
            return None;
        }
        if keys::is_webos(code) {
            // Colour keys, channel keys and the cursor's show/hide events stay on the TV.
            return None;
        }
        if let Some(key) = remote.filter(|_| self.settings.remote_cursor) {
            if !repeat {
                for input in self.cursor.press(key, down, self.ms()) {
                    self.send(input);
                }
            }
            return None;
        }
        if let Some(virtual_key) = scancode.and_then(keyboard::key) {
            self.send(Input::Key {
                code: virtual_key,
                down,
            });
        }
        None
    }

    fn toggle_menu(&mut self) {
        if self.menu.is_some() {
            self.menu = None;
            self.overlay.set_menu_open(false);
            return;
        }
        self.cursor.reset();
        self.menu = Some(0);
        self.overlay.set_menu_title(language_text("Сеанс").into());
        self.refresh_menu();
        self.overlay.set_menu_open(true);
        self.set_menu(0);
    }

    fn refresh_menu(&self) {
        let on_off = |on: bool| language_text(if on { "вкл." } else { "выкл." });
        let items: Vec<MenuItem> = self
            .choices
            .iter()
            .map(|choice| {
                let (label, hint) = match choice {
                    Choice::Continue => ("Продолжить", String::new()),
                    Choice::Disconnect => ("Отключиться", String::new()),
                    Choice::EndGame => ("Завершить игру на хосте", String::new()),
                    Choice::Sleep => ("Усыпить компьютер", String::new()),
                    Choice::RemoteCursor => (
                        "Стрелки пульта: курсор",
                        on_off(self.settings.remote_cursor).to_owned(),
                    ),
                    Choice::Metrics => ("Метрики", on_off(self.settings.show_metrics).to_owned()),
                    Choice::Escape => ("Отправить Esc", String::new()),
                };
                MenuItem {
                    label: language_text(label).into(),
                    hint: hint.into(),
                }
            })
            .collect();
        self.overlay
            .set_menu_items(ModelRc::new(VecModel::from(items)));
    }

    fn set_menu(&mut self, index: usize) {
        self.menu = Some(index);
        self.overlay
            .set_menu_index(i32::try_from(index).unwrap_or(0));
    }

    /// A menu entry was chosen. `Some` when the user leaves.
    fn choose(&mut self, index: usize) -> Option<Leave> {
        let choice = *self.choices.get(index)?;
        match choice {
            Choice::Continue => self.toggle_menu(),
            Choice::Disconnect => return Some(Leave::Session),
            Choice::EndGame => return Some(Leave::EndGame),
            Choice::Sleep => return Some(Leave::Sleep),
            Choice::RemoteCursor => {
                // For this session only, as on Android TV.
                self.settings.remote_cursor = !self.settings.remote_cursor;
                self.refresh_menu();
            }
            Choice::Metrics => {
                self.settings.show_metrics = !self.settings.show_metrics;
                self.refresh_menu();
            }
            Choice::Escape => {
                self.toggle_menu();
                self.send(Input::Key {
                    code: 0x1b,
                    down: true,
                });
                self.send(Input::Key {
                    code: 0x1b,
                    down: false,
                });
            }
        }
        None
    }

    fn forward_to_overlay(&self, event: &SdlEvent) {
        let window = self.overlay.window();
        let scale = window.scale_factor();
        let position = |x: i32, y: i32| super::platform::logical(x, y, scale);
        use slint::platform::{PointerEventButton, WindowEvent};
        let event = match *event {
            SdlEvent::MouseMotion { x, y, .. } => WindowEvent::PointerMoved {
                position: position(x, y),
            },
            SdlEvent::MouseButtonDown { x, y, .. } => WindowEvent::PointerPressed {
                position: position(x, y),
                button: PointerEventButton::Left,
            },
            SdlEvent::MouseButtonUp { x, y, .. } => WindowEvent::PointerReleased {
                position: position(x, y),
                button: PointerEventButton::Left,
            },
            _ => return,
        };
        window.dispatch_event(event);
    }

    fn apply_clicks(&mut self) -> Option<Leave> {
        let (chosen, hovered) = {
            let mut clicks = self.clicks.borrow_mut();
            (clicks.chosen.take(), clicks.hovered.take())
        };
        if let Some(index) = hovered {
            self.set_menu(index);
        }
        chosen.and_then(|index| self.choose(index))
    }

    /// The user left: give the stream up, close the overlay; the rest runs on a thread.
    pub fn leave(self, media: &mut NdlMedia, leave: Leave) -> Outcome {
        let Self {
            session,
            overlay,
            mut pads,
            ..
        } = self;
        if let (Some(pads), Some(client)) = (pads.as_mut(), session.client())
            && let Err(error) = pads.release(client)
        {
            log::debug!("Controllers not released: {error:#}");
        }
        if let Err(error) = overlay.hide() {
            log::warn!("Overlay not hidden: {error}");
        }
        session.leave(media, leave)
    }

    pub fn close(self) {
        if let Err(error) = self.overlay.hide() {
            log::warn!("Overlay not hidden: {error}");
        }
    }

    pub fn app(&self) -> i32 {
        self.session.plan().app
    }

    pub fn auto_end_app(&self) -> bool {
        self.session.plan().auto_end_app
    }
}

fn feedback(pads: &mut Option<Pads>, event: Event) {
    let Some(pads) = pads.as_mut() else {
        return;
    };
    match event {
        Event::GamepadRumble { slot, low, high } => pads.rumble(slot, low, high),
        Event::GamepadTriggerRumble { slot, left, right } => {
            pads.rumble_triggers(slot, left, right);
        }
        Event::GamepadLed {
            slot,
            rgb: [r, g, b],
        } => pads.led(slot, r, g, b),
        Event::GamepadTriggerEffects { slot, left, right } => {
            pads.trigger_effects(slot, left, right);
        }
        Event::GamepadMotionRequest {
            slot,
            sensor,
            rate_hz,
        } => pads.request_motion(slot, sensor, rate_hz),
        _ => {}
    }
}

fn language_text(source: &str) -> &str {
    rustylight_launcher::locale::current().text(source)
}

/// After a session, on its own thread: closes the app on the host if asked, stores the
/// profile and tells the launcher.
pub fn wrap_up(app: &App, outcome: Outcome, game: i32, auto_end: bool) {
    let store = app.store.clone();
    let generation = app.generation.clone();
    let (client, leave, message) = match outcome {
        Outcome::Left {
            client,
            leave: Leave::Session,
        } if auto_end => (Some(client), Leave::EndGame, None),
        Outcome::Left { client, leave } => (Some(client), leave, None),
        Outcome::Failed { client, message } => (
            client,
            Leave::Session,
            (!message.is_empty()).then_some(message),
        ),
    };
    let spawned = std::thread::Builder::new()
        .name("session-end".into())
        .spawn(move || {
            let mut message = message;
            if let Some(mut client) = client {
                if let Err(error) = finish(&mut client, game, leave) {
                    message.get_or_insert_with(|| rustylight_app::user_error(&error));
                }
                match client
                    .snapshot()
                    .and_then(|bytes| store.write(PROFILE, &bytes))
                {
                    Ok(()) => {
                        generation.fetch_add(1, Ordering::AcqRel);
                    }
                    Err(error) => log::warn!("Profile not saved after the session: {error:#}"),
                }
            }
            let _ = rustylight_launcher::slint::invoke_from_event_loop(move || {
                rustylight_launcher::session_ended(message);
            });
        });
    if let Err(error) = spawned {
        log::error!("Session end not run: {error}");
        rustylight_launcher::session_ended(Some(error.to_string()));
    }
}
