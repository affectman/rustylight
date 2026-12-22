//! Background worker of the launcher: one serial worker owns the client; probes, discovery,
//! catalogs and covers run on short-lived threads with a snapshot of the client state.
use crate::Prefs;
use anyhow::{Result, anyhow};
use rustylight_app::{App, Client, HostStatus, Info, Profile};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// Wakes the UI thread after an update was queued.
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// Persists a settings draft: runs on the worker with the client and the launcher preferences;
/// both are stored afterwards.
pub type SaveJob = Box<dyn FnOnce(&mut Client, &mut Prefs) -> Result<()> + Send>;

/// Platform part of the worker thread.
pub trait Host: Send + 'static {
    fn load_client(&mut self) -> Result<Client>;
    fn save_client(&mut self, client: &Client) -> Result<()>;
    fn load_prefs(&mut self) -> Result<Prefs>;
    fn save_prefs(&mut self, prefs: &Prefs) -> Result<()>;
    /// Streams `app` with `mode` ("launch", "resume", "takeover" or "switch:<id>") and returns when the
    /// session ends. `preset` is the app's own preset from [`crate::Front::presets`].
    /// `Ok(true)` closes the launcher. The client is reloaded afterwards.
    fn play(
        &mut self,
        client: &mut Client,
        info: &Info,
        app: i32,
        mode: &str,
        preset: Option<i32>,
    ) -> Result<bool>;
    /// Moves the stored client profile aside, keeping a copy, so the next load starts with a new
    /// identity. Every computer has to be paired again.
    fn reset_client(&mut self) -> Result<()> {
        Err(anyhow!("Сброс профиля недоступен на этой платформе"))
    }
    /// Moves the stored launcher and stream settings aside, keeping a copy.
    fn reset_prefs(&mut self) -> Result<()> {
        Err(anyhow!("Сброс настроек недоступен на этой платформе"))
    }
    /// What the user should know about the last load, e.g. settings replaced by defaults.
    fn startup_notice(&mut self) -> Option<Notice> {
        None
    }
    /// Someone else in the process saved the profile since this host last read or wrote it (on
    /// Android the player activity does after a session). The worker then rereads it before the
    /// next action instead of overwriting it with its stale copy.
    fn client_changed(&mut self) -> bool {
        false
    }
    /// A folder for host cover art: covers load from it before the host is asked, so a catalog
    /// refresh downloads only what is new. None keeps covers in memory only.
    fn cover_cache(&self) -> Option<PathBuf> {
        None
    }
}

/// A status line for the user: `message` is a [`crate::locale`] key, `detail` is shown as is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub message: &'static str,
    pub detail: String,
}

pub enum Action {
    RefreshStatuses,
    SaveSettings(SaveJob),
    Open(String),
    /// Refreshes a host's catalog; the ids are apps whose covers the launcher already shows.
    Catalog(String, Vec<i32>),
    Pair {
        address: String,
        pin: String,
        /// Set by the launcher when the user leaves the PIN page.
        cancelled: Arc<AtomicBool>,
    },
    Forget(String),
    /// Restart the computer at this address (Rustyshine).
    Restart(String),
    /// Put the computer at this address to sleep (Rustyshine).
    Sleep(String),
    Play(String, i32, bool),
    /// Continue the game another paired device runs (Rustyshine).
    TakeOver(String, i32),
    End(String, i32),
    Switch(String, i32, i32),
    SetHidden(String, String, i32, bool),
    SetAutostart(String, String, Option<i32>),
    /// Lists a host's apps by name (true) or in the host's order.
    SetSorted(String, String, bool),
    SetAppPreset(String, String, i32, Option<i32>),
    /// Wake the computer and open it once it answers. Set by the launcher when the user
    /// stops waiting.
    Wake(String, Arc<AtomicBool>),
    Rename(String, String),
    /// Load the stored state again after [`Update::Unavailable`].
    RetryStart,
    /// [`Host::reset_client`], then load again.
    ResetProfile,
    /// [`Host::reset_prefs`], then load again.
    ResetSettings,
}

pub enum Outcome {
    Hosts,
    Pair(Info),
    Library(Info, Vec<App>),
    Exit,
}

pub type Cover = SharedPixelBuffer<Rgba8Pixel>;

/// Background work that finishes on the platform front, on the UI thread.
pub type FrontWork = Box<dyn FnOnce(&mut dyn crate::Front) + Send>;

pub enum Update {
    Ready {
        saved: Vec<(String, String)>,
        last: Option<(String, i32, Profile)>,
        profile: Profile,
        record_metrics: bool,
        prefs: Prefs,
        notice: Option<Notice>,
    },
    /// The stored state could not be loaded. The worker waits for [`Action::RetryStart`],
    /// [`Action::ResetProfile`] or [`Action::ResetSettings`] and answers anything else with this.
    Unavailable(anyhow::Error),
    Completed {
        result: Result<Outcome>,
        saved: Vec<(String, String)>,
        last: Option<(String, i32, Profile)>,
        prefs: Prefs,
    },
    Discovered(Result<Vec<(String, String)>>),
    Statuses(Result<Vec<HostStatus>>),
    SettingsSaved {
        result: Result<()>,
        profile: Profile,
        record_metrics: bool,
        prefs: Prefs,
    },
    Catalog(String, Result<(Info, Vec<App>)>),
    Cover(String, String, i32, Instant, Cover),
    /// Work for the platform front, e.g. the result of an update check.
    Front(FrontWork),
    /// A line for the status of the home page, a message of the catalog: a newer release.
    Notice(String),
}

#[derive(Clone)]
pub struct Sender {
    tx: mpsc::Sender<Update>,
    notify: Notify,
}

impl Sender {
    pub fn new(tx: mpsc::Sender<Update>, notify: Notify) -> Self {
        Self { tx, notify }
    }

    pub fn send(&self, update: Update) -> bool {
        let sent = self.tx.send(update).is_ok();
        (self.notify)();
        sent
    }
}

/// Cover art arrives as JPEG/PNG box art; keep enough pixels for the hero image.
pub fn cover_image(bytes: &[u8]) -> Result<Cover> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    anyhow::ensure!(
        matches!(
            reader.format(),
            Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)
        ),
        "Неподдерживаемый формат обложки"
    );
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(24 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode()?.thumbnail(480, 640).to_rgba8();
    Ok(SharedPixelBuffer::clone_from_slice(
        image.as_raw(),
        image.width(),
        image.height(),
    ))
}

/// A cached cover older than this is downloaded again, so a changed box art shows up.
const COVER_FRESH: Duration = Duration::from_secs(7 * 24 * 3600);

/// The cache folder of one host. The host's id comes from the network, so it is reduced to a
/// safe file name.
fn cover_folder(cache: &Path, host: &str) -> PathBuf {
    let name: String = host
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(64)
        .collect();
    cache.join(if name.is_empty() { "host" } else { &name })
}

/// The stored box art of an app if it is fresh and still decodes; a damaged file is removed.
fn cached_cover(folder: &Path, id: i32) -> Option<(Vec<u8>, Cover)> {
    let path = folder.join(format!("{id}.img"));
    let fresh = std::fs::metadata(&path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age < COVER_FRESH);
    if !fresh {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    match cover_image(&bytes) {
        Ok(cover) => Some((bytes, cover)),
        Err(_) => {
            let _ = std::fs::remove_file(&path);
            None
        }
    }
}

fn store_cover(folder: &Path, id: i32, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let temp = folder.join(format!("{id}.img.tmp"));
    std::fs::write(&temp, bytes)?;
    std::fs::rename(&temp, folder.join(format!("{id}.img")))
}

fn load_covers(
    client: &Client,
    address: String,
    host: String,
    ids: Vec<i32>,
    cache: Option<PathBuf>,
    sender: Sender,
) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let load = client.asset_loader()?;
    let generation = Instant::now();
    thread::spawn(move || {
        let folder = cache.map(|cache| cover_folder(&cache, &host));
        for id in ids {
            let cached = folder
                .as_deref()
                .and_then(|folder| cached_cover(folder, id));
            let cover = match cached {
                Some((_, cover)) => Ok(Some(cover)),
                None => load(id).and_then(|asset| {
                    let Some(bytes) = asset else { return Ok(None) };
                    let cover = cover_image(&bytes)?;
                    if let Some(folder) = &folder
                        && let Err(error) = store_cover(folder, id, &bytes)
                    {
                        log::warn!("Cover {id} not cached: {error}");
                    }
                    Ok(Some(cover))
                }),
            };
            match cover {
                Ok(Some(cover)) => {
                    if !sender.send(Update::Cover(
                        address.clone(),
                        host.clone(),
                        id,
                        generation,
                        cover,
                    )) {
                        break;
                    }
                }
                Ok(None) => {}
                Err(error) => log::warn!("Обложка {id} недоступна: {error:#}"),
            }
        }
    });
    Ok(())
}

struct Worker {
    host: Box<dyn Host>,
    client: Client,
    prefs: Prefs,
}

impl Worker {
    fn open(&mut self, address: &str) -> Result<Outcome> {
        let info = self.client.inspect(address)?;
        self.host.save_client(&self.client)?;
        if info.paired {
            Ok(Outcome::Library(info, self.client.apps()?))
        } else {
            Ok(Outcome::Pair(info))
        }
    }

    fn play(&mut self, address: &str, app: i32, mode: &str) -> Result<Outcome> {
        let info = self.client.inspect(address)?;
        self.host.save_client(&self.client)?;
        if !info.paired {
            return Ok(Outcome::Pair(info));
        }
        let preset = self.prefs.app_preset(&info.id, app);
        let result = self.host.play(&mut self.client, &info, app, mode, preset);
        match self.host.load_client() {
            Ok(client) => self.client = client,
            Err(error) if result.is_err() => {
                log::warn!("Не удалось перечитать профиль после ошибки плеера: {error:#}");
            }
            Err(error) => return Err(error),
        }
        if result? {
            return Ok(Outcome::Exit);
        }
        self.open(address)
    }

    fn run(&mut self, action: Action) -> Result<Outcome> {
        match action {
            // Autostart is the launcher's decision (once per host and launch), not every open's.
            Action::Open(address) => self.open(&address),
            Action::Pair {
                address,
                pin,
                cancelled,
            } => {
                self.client
                    .pair_while(&pin, &|| !cancelled.load(Ordering::Acquire))?;
                self.host.save_client(&self.client)?;
                self.open(&address)
            }
            Action::Forget(address) => {
                let host = self.client.host_id(&address);
                self.client.forget(&address)?;
                self.host.save_client(&self.client)?;
                if let Some(host) = host {
                    let mut prefs = self.prefs.clone();
                    prefs.forget_host(&host);
                    self.host.save_prefs(&prefs)?;
                    self.prefs = prefs;
                    if let Some(cache) = self.host.cover_cache() {
                        let _ = std::fs::remove_dir_all(cover_folder(&cache, &host));
                    }
                }
                log::info!("Launcher computer removed");
                Ok(Outcome::Hosts)
            }
            Action::End(address, expected) => {
                self.client.inspect(&address)?;
                self.client.cancel_expected(expected)?;
                self.host.save_client(&self.client)?;
                self.open(&address)
            }
            Action::Switch(address, expected, id) => {
                self.play(&address, id, &format!("switch:{expected}"))
            }
            Action::Play(address, id, resume) => {
                self.play(&address, id, if resume { "resume" } else { "launch" })
            }
            Action::TakeOver(address, id) => self.play(&address, id, "takeover"),
            Action::SetHidden(address, host, id, hidden) => {
                let mut prefs = self.prefs.clone();
                prefs.set_hidden(&host, id, hidden);
                self.host.save_prefs(&prefs)?;
                self.prefs = prefs;
                self.open(&address)
            }
            Action::SetAutostart(address, host, id) => {
                let mut prefs = self.prefs.clone();
                prefs.set_autostart(&host, id);
                self.host.save_prefs(&prefs)?;
                self.prefs = prefs;
                self.open(&address)
            }
            Action::SetSorted(address, host, sorted) => {
                let mut prefs = self.prefs.clone();
                prefs.set_sorted(&host, sorted);
                self.host.save_prefs(&prefs)?;
                self.prefs = prefs;
                self.open(&address)
            }
            Action::SetAppPreset(address, host, app, preset) => {
                let mut prefs = self.prefs.clone();
                prefs.set_app_preset(&host, app, preset);
                self.host.save_prefs(&prefs)?;
                self.prefs = prefs;
                self.open(&address)
            }
            Action::Wake(address, cancelled) => {
                let woken = std::cell::RefCell::new(self);
                wait_awake(
                    &cancelled,
                    WAKE_PATIENCE,
                    || woken.borrow().client.wake_host(&address),
                    || woken.borrow_mut().open(&address),
                    thread::sleep,
                )
            }
            Action::Restart(address) => {
                self.client.inspect(&address)?;
                self.client.restart_host()?;
                self.host.save_client(&self.client)?;
                log::info!("Launcher asked the computer to restart");
                Ok(Outcome::Hosts)
            }
            Action::Sleep(address) => {
                self.client.inspect(&address)?;
                self.client.sleep_host()?;
                self.host.save_client(&self.client)?;
                log::info!("Launcher asked the computer to sleep");
                Ok(Outcome::Hosts)
            }
            Action::Rename(address, name) => {
                self.client.rename_host(&address, &name)?;
                self.host.save_client(&self.client)?;
                log::info!("Launcher computer renamed");
                Ok(Outcome::Hosts)
            }
            Action::RetryStart => Ok(Outcome::Hosts),
            Action::ResetProfile => {
                self.host.reset_client()?;
                self.client = self.host.load_client()?;
                log::info!("Launcher profile reset");
                Ok(Outcome::Hosts)
            }
            Action::ResetSettings => {
                self.host.reset_prefs()?;
                self.prefs = self.host.load_prefs()?;
                log::info!("Launcher settings reset");
                Ok(Outcome::Hosts)
            }
            Action::RefreshStatuses | Action::SaveSettings(_) | Action::Catalog(..) => {
                unreachable!("background requests are handled separately")
            }
        }
    }

    fn save(&mut self, job: SaveJob) -> Result<()> {
        let mut client = Client::new(Some(&self.client.snapshot()?))?;
        let mut prefs = self.prefs.clone();
        job(&mut client, &mut prefs)?;
        self.host.save_client(&client)?;
        self.host.save_prefs(&prefs)?;
        self.client = client;
        self.prefs = prefs;
        Ok(())
    }
}

/// How long a computer may take to wake up before the launcher gives up.
const WAKE_PATIENCE: Duration = Duration::from_secs(90);
/// A magic packet goes out again this often: a sleeping network card may miss one.
const WAKE_AGAIN: Duration = Duration::from_secs(5);
/// How often the launcher looks whether the computer answers.
const WAKE_LOOK: Duration = Duration::from_secs(2);

/// Wake a computer and open it once it answers: the library, or the PIN page of a computer
/// that was not paired. Its own answer (refused, revoked) ends the wait at once.
fn wait_awake(
    cancelled: &AtomicBool,
    patience: Duration,
    mut wake: impl FnMut() -> Result<()>,
    mut open: impl FnMut() -> Result<Outcome>,
    mut sleep: impl FnMut(Duration),
) -> Result<Outcome> {
    let started = Instant::now();
    let mut waited = Duration::ZERO;
    let mut woken_at = None;
    loop {
        anyhow::ensure!(!cancelled.load(Ordering::Acquire), "Пробуждение отменено");
        if woken_at.is_none_or(|at| waited.saturating_sub(at) >= WAKE_AGAIN) {
            wake()?;
            woken_at = Some(waited);
        }
        match open() {
            Ok(outcome) => return Ok(outcome),
            Err(error) if rustylight_app::terminal_resume_error(&error) => return Err(error),
            Err(error) if waited >= patience || started.elapsed() >= patience => {
                return Err(error.context("Компьютер не проснулся за полторы минуты"));
            }
            Err(_) => {}
        }
        sleep(WAKE_LOOK);
        waited += WAKE_LOOK;
    }
}

/// Loads the stored state. While it cannot be read the worker stays alive: the launcher offers to
/// retry or to reset the profile or the settings, instead of failing every later request.
fn open(
    mut host: Box<dyn Host>,
    sender: &Sender,
    requests: &mpsc::Receiver<Action>,
) -> Option<Worker> {
    loop {
        let loaded = host
            .load_client()
            .and_then(|client| Ok((client, host.load_prefs()?)));
        match loaded {
            Ok((client, prefs)) => {
                return Some(Worker {
                    host,
                    client,
                    prefs,
                });
            }
            Err(error) => {
                log::error!("Launcher state unavailable: {error:#}");
                if !sender.send(Update::Unavailable(error)) {
                    return None;
                }
            }
        }
        loop {
            let reset = match requests.recv().ok()? {
                Action::RetryStart => Ok(()),
                Action::ResetProfile => host.reset_client(),
                Action::ResetSettings => host.reset_prefs(),
                // Background requests only resume once the state is back.
                Action::RefreshStatuses => {
                    sender.send(Update::Statuses(Ok(vec![])));
                    continue;
                }
                Action::Catalog(address, _) => {
                    sender.send(Update::Catalog(
                        address,
                        Err(anyhow!("Сохранённые данные приложения недоступны")),
                    ));
                    continue;
                }
                _ => Err(anyhow!("Сохранённые данные приложения недоступны")),
            };
            match reset {
                Ok(()) => break,
                Err(error) => {
                    log::error!("Launcher state still unavailable: {error:#}");
                    if !sender.send(Update::Unavailable(error)) {
                        return None;
                    }
                }
            }
        }
    }
}

/// Starts the serial worker. Returns the request channel.
pub fn start(host: Box<dyn Host>, sender: Sender) -> mpsc::Sender<Action> {
    let (tx, requests) = mpsc::channel();
    thread::spawn(move || {
        let Some(mut worker) = open(host, &sender, &requests) else {
            return;
        };
        let notice = worker.host.startup_notice();
        sender.send(Update::Ready {
            saved: worker.client.saved(),
            last: worker.client.last(),
            profile: worker.client.profile(),
            record_metrics: worker.client.record_metrics(),
            prefs: worker.prefs.clone(),
            notice,
        });
        for action in requests {
            // Not between opening a computer and pairing with it: pairing needs that selection.
            if !matches!(action, Action::Pair { .. }) && worker.host.client_changed() {
                match worker.host.load_client() {
                    Ok(client) => worker.client = client,
                    Err(error) => log::warn!("Не удалось перечитать профиль: {error:#}"),
                }
            }
            match action {
                Action::SaveSettings(job) => {
                    let result = worker.save(job);
                    if !sender.send(Update::SettingsSaved {
                        result,
                        profile: worker.client.profile(),
                        record_metrics: worker.client.record_metrics(),
                        prefs: worker.prefs.clone(),
                    }) {
                        break;
                    }
                }
                Action::RefreshStatuses => {
                    let snapshot = worker.client.snapshot();
                    let sender = sender.clone();
                    thread::spawn(move || {
                        let result = snapshot
                            .and_then(|bytes| Client::new(Some(&bytes)))
                            .map(|client| client.host_statuses());
                        sender.send(Update::Statuses(result));
                    });
                }
                Action::Catalog(address, shown) => {
                    let snapshot = worker.client.snapshot();
                    let sender = sender.clone();
                    let cache = worker.host.cover_cache();
                    thread::spawn(move || {
                        let result = snapshot
                            .and_then(|bytes| Client::new(Some(&bytes)))
                            .and_then(|mut client| {
                                let info = client.inspect(&address)?;
                                anyhow::ensure!(info.paired, "Требуется сопряжение с компьютером");
                                let apps = client.apps()?;
                                Ok((client, info, apps))
                            });
                        match result {
                            Ok((client, info, apps)) => {
                                // The launcher keeps the covers it shows; only new apps need one.
                                let ids = apps
                                    .iter()
                                    .map(|app| app.id)
                                    .filter(|id| !shown.contains(id))
                                    .collect();
                                let host = info.id.clone();
                                if sender.send(Update::Catalog(address.clone(), Ok((info, apps))))
                                    && let Err(error) =
                                        load_covers(&client, address, host, ids, cache, sender)
                                {
                                    log::warn!("Не удалось загрузить обложки: {error:#}");
                                }
                            }
                            Err(error) => {
                                sender.send(Update::Catalog(address, Err(error)));
                            }
                        }
                    });
                }
                action => {
                    let result = worker.run(action);
                    let library = match &result {
                        Ok(Outcome::Library(info, apps)) => Some((
                            info.address.clone(),
                            info.id.clone(),
                            apps.iter().map(|app| app.id).collect(),
                        )),
                        _ => None,
                    };
                    if !sender.send(Update::Completed {
                        result,
                        saved: worker.client.saved(),
                        last: worker.client.last(),
                        prefs: worker.prefs.clone(),
                    }) {
                        break;
                    }
                    if let Some((address, host, ids)) = library
                        && let Err(error) = load_covers(
                            &worker.client,
                            address,
                            host,
                            ids,
                            worker.host.cover_cache(),
                            sender.clone(),
                        )
                    {
                        log::warn!("Не удалось загрузить обложки: {error:#}");
                    }
                }
            }
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn png() -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(30, 40, image::Rgba([200, 30, 30, 255]))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    fn scratch(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("rustylight-covers-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder
    }

    #[test]
    fn a_woken_computer_is_opened_once_it_answers() {
        let (wakes, looks) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
        let cancelled = AtomicBool::new(false);
        // Asleep for eleven seconds: six looks, a packet every five seconds.
        let outcome = wait_awake(
            &cancelled,
            WAKE_PATIENCE,
            || {
                wakes.set(wakes.get() + 1);
                Ok(())
            },
            || {
                looks.set(looks.get() + 1);
                if looks.get() < 7 {
                    anyhow::bail!("timed out")
                }
                Ok(Outcome::Hosts)
            },
            |_| {},
        );
        assert!(matches!(outcome, Ok(Outcome::Hosts)));
        assert_eq!((looks.get(), wakes.get()), (7, 3));

        // A computer that never wakes: the wait ends with why.
        let never = wait_awake(
            &cancelled,
            Duration::from_secs(10),
            || Ok(()),
            || anyhow::bail!("timed out"),
            |_| {},
        );
        let said = format!("{:#}", never.err().unwrap());
        assert!(said.starts_with("Компьютер не проснулся"), "{said}");

        // The computer's own refusal is final, and so is the user leaving.
        let looks = std::cell::Cell::new(0);
        let revoked = wait_awake(
            &cancelled,
            WAKE_PATIENCE,
            || Ok(()),
            || {
                looks.set(looks.get() + 1);
                Err(rustylight_app::HostError::Revoked.into())
            },
            |_| {},
        );
        assert!(revoked.is_err());
        assert_eq!(looks.get(), 1);
        cancelled.store(true, Ordering::Release);
        assert!(
            wait_awake(
                &cancelled,
                WAKE_PATIENCE,
                || Ok(()),
                || Ok(Outcome::Hosts),
                |_| {}
            )
            .is_err()
        );
    }

    #[test]
    fn covers_are_cached_per_host_and_damaged_or_stale_files_are_dropped() {
        let cache = scratch("cache");
        // A host id from the network becomes a plain folder name.
        let folder = cover_folder(&cache, "../B2F4-x:y/..");
        assert_eq!(folder, cache.join("B2F4-xy"));
        assert_eq!(cover_folder(&cache, "///"), cache.join("host"));
        assert!(cached_cover(&folder, 7).is_none());
        store_cover(&folder, 7, &png()).unwrap();
        let (bytes, cover) = cached_cover(&folder, 7).expect("a fresh cover is read back");
        assert_eq!(bytes, png());
        assert_eq!(
            cover.width() * 4,
            cover.height() * 3,
            "the picture keeps its shape"
        );
        // Too old: downloaded again instead.
        std::fs::File::options()
            .write(true)
            .open(folder.join("7.img"))
            .unwrap()
            .set_modified(std::time::SystemTime::now() - COVER_FRESH - Duration::from_secs(60))
            .unwrap();
        assert!(cached_cover(&folder, 7).is_none());
        // Damaged: removed, so the next refresh stores a good copy.
        std::fs::write(folder.join("8.img"), b"not an image").unwrap();
        assert!(cached_cover(&folder, 8).is_none());
        assert!(!folder.join("8.img").exists());
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// Fails to load the profile until it is reset, as an undecryptable profile does.
    struct BrokenProfile {
        broken: Arc<Mutex<bool>>,
        resets: Arc<Mutex<Vec<&'static str>>>,
    }

    impl Host for BrokenProfile {
        fn load_client(&mut self) -> Result<Client> {
            anyhow::ensure!(!*self.broken.lock().unwrap(), "profile cannot be decrypted");
            Client::new(None)
        }
        fn save_client(&mut self, _: &Client) -> Result<()> {
            Ok(())
        }
        fn load_prefs(&mut self) -> Result<Prefs> {
            Ok(Prefs::default())
        }
        fn save_prefs(&mut self, _: &Prefs) -> Result<()> {
            Ok(())
        }
        fn play(
            &mut self,
            _: &mut Client,
            _: &Info,
            _: i32,
            _: &str,
            _: Option<i32>,
        ) -> Result<bool> {
            Ok(false)
        }
        fn reset_client(&mut self) -> Result<()> {
            self.resets.lock().unwrap().push("profile");
            *self.broken.lock().unwrap() = false;
            Ok(())
        }
        fn reset_prefs(&mut self) -> Result<()> {
            self.resets.lock().unwrap().push("settings");
            Ok(())
        }
        fn startup_notice(&mut self) -> Option<Notice> {
            Some(Notice {
                message: "notice",
                detail: "copy".into(),
            })
        }
    }

    fn next(updates: &mpsc::Receiver<Update>) -> Update {
        updates
            .recv_timeout(Duration::from_secs(30))
            .expect("the worker answers")
    }

    #[test]
    fn an_unreadable_profile_keeps_the_worker_until_a_retry_or_reset_succeeds() {
        let broken = Arc::new(Mutex::new(true));
        let resets = Arc::new(Mutex::new(vec![]));
        let (tx, updates) = mpsc::channel();
        let requests = start(
            Box::new(BrokenProfile {
                broken: broken.clone(),
                resets: resets.clone(),
            }),
            Sender::new(tx, Arc::new(|| {})),
        );
        assert!(matches!(next(&updates), Update::Unavailable(_)));
        // Ordinary requests are answered instead of being lost with a dead worker.
        requests.send(Action::Open("10.0.0.2".into())).unwrap();
        assert!(matches!(next(&updates), Update::Unavailable(_)));
        requests.send(Action::RefreshStatuses).unwrap();
        assert!(matches!(next(&updates), Update::Statuses(Ok(list)) if list.is_empty()));
        requests.send(Action::RetryStart).unwrap();
        assert!(matches!(next(&updates), Update::Unavailable(_)));
        requests.send(Action::ResetSettings).unwrap();
        assert!(matches!(next(&updates), Update::Unavailable(_)));
        requests.send(Action::ResetProfile).unwrap();
        match next(&updates) {
            Update::Ready { notice, .. } => assert_eq!(notice.unwrap().detail, "copy"),
            _ => panic!("the worker starts after the reset"),
        }
        assert_eq!(*resets.lock().unwrap(), ["settings", "profile"]);
        // Afterwards the worker serves requests normally.
        requests.send(Action::RetryStart).unwrap();
        assert!(matches!(
            next(&updates),
            Update::Completed {
                result: Ok(Outcome::Hosts),
                ..
            }
        ));
    }
}
