//! A connection-scoped worker handles desktop clipboard contents and TLS transfers.
//! The session loop opens the native dialogs without waiting for them (the stream keeps playing
//! while one is open), polls them once per pass and puts requests in bounded queues.
use anyhow::{Context, Result, ensure};
use rfd::{MessageButtons, MessageDialogResult};
use rustylight_app::{
    Client, ClipboardChannel, ClipboardDirection, ClipboardKind, ClipboardOffer, ClipboardStatus,
    extensions,
};
use sdl2::video::Window;
use std::{
    collections::HashSet,
    fs::File,
    future::Future,
    io::{self, Read, Seek},
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Mutex, Weak,
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError},
    },
    task::{Context as TaskContext, Poll, Waker},
    thread,
    time::{Duration, Instant},
};

use crate::extras::clipboard_platform::{
    ClipboardImage, PickedFile, PixelDigest, clipboard_sequence, pick_download_file,
    pick_upload_file, read_png, save_download, write_png,
};

/// How often the worker asks the host for its offers while something happens: a new offer,
/// an upload that waits for the owner's approval, a command of the user.
const POLL_PERIOD: Duration = Duration::from_millis(750);
/// Where the period grows to while nothing changes. Each look is a new TLS connection over
/// the network the stream uses; a stream of hours made one every 750 ms before.
const IDLE_POLL: Duration = Duration::from_secs(6);

/// The period after a look: short while something happens, doubling while nothing does.
fn next_period(current: Duration, active: bool) -> Duration {
    if active {
        POLL_PERIOD
    } else {
        (current * 2).min(IDLE_POLL)
    }
}

enum Source {
    Png(Vec<u8>),
    File(PathBuf),
}

enum Command {
    ClipboardChanged,
    Offer(Source),
    /// The offer, where to save it, and whether the save dialog confirmed replacing a file.
    Download(ClipboardOffer, PathBuf, bool),
    Reject(String),
}

enum Update {
    Offers(Vec<ClipboardOffer>),
    Notice(String),
}

#[derive(Default)]
struct ClipboardChanges {
    revision: u64,
    observed_revision: u64,
    sequence: Option<u64>,
    request: Option<ClipboardRequest>,
    local_text: Option<(u64, String)>,
    outgoing_png: Option<OutgoingPng>,
}

enum ClipboardRequest {
    ReadLocal,
    WriteText(String),
    WritePng(Vec<u8>),
}

enum OutgoingPng {
    Replace(Vec<u8>),
    Clear,
}

impl ClipboardChanges {
    fn request(&mut self, request: ClipboardRequest, sequence: Option<u64>) -> bool {
        if matches!(request, ClipboardRequest::ReadLocal)
            && sequence.is_some()
            && sequence == self.sequence
        {
            return false;
        }
        self.revision = self.revision.wrapping_add(1);
        self.sequence = sequence;
        if !matches!(request, ClipboardRequest::ReadLocal) {
            self.local_text = None;
            self.outgoing_png = Some(OutgoingPng::Clear);
        }
        self.request = Some(request);
        true
    }

    fn observed(&self) -> bool {
        self.observed_revision == self.revision
    }

    fn take_local_text(&mut self) -> Option<String> {
        if self
            .local_text
            .as_ref()
            .is_some_and(|(revision, _)| *revision == self.revision)
        {
            self.local_text.take().map(|(_, text)| text)
        } else {
            None
        }
    }
}

enum Payload {
    Png(Vec<u8>),
    File(File),
}

struct Pending {
    id: String,
    name: String,
    size: u64,
    payload: Payload,
}

struct PngUpload<'a, F> {
    remaining: &'a [u8],
    current: F,
}

impl<F: FnMut() -> bool> Read for PngUpload<'_, F> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if !(self.current)() {
            return Err(io::Error::other(
                "Clipboard PNG changed before upload completed",
            ));
        }
        self.remaining.read(buffer)
    }
}

impl Pending {
    fn offer(channel: &ClipboardChannel, source: Source) -> Result<Self> {
        let (kind, name, size, payload) = match source {
            Source::Png(data) => (
                ClipboardKind::Png,
                "clipboard.png".to_owned(),
                data.len() as u64,
                Payload::Png(data),
            ),
            Source::File(path) => {
                ensure!(path.metadata()?.is_file(), "Выберите обычный файл");
                let file = File::open(&path)?;
                let metadata = file.metadata()?;
                ensure!(metadata.is_file(), "Выберите обычный файл");
                let name = path
                    .file_name()
                    .context("У файла нет имени")?
                    .to_string_lossy();
                (
                    ClipboardKind::File,
                    safe_name(&name),
                    metadata.len(),
                    Payload::File(file),
                )
            }
        };
        let id = channel.offer(kind, &name, size)?;
        Ok(Self {
            id,
            name,
            size,
            payload,
        })
    }

    fn kind(&self) -> ClipboardKind {
        match self.payload {
            Payload::Png(_) => ClipboardKind::Png,
            Payload::File(_) => ClipboardKind::File,
        }
    }

    fn send(
        &mut self,
        channel: &ClipboardChannel,
        offer: &ClipboardOffer,
        png_current: impl FnMut() -> bool,
    ) -> Result<()> {
        ensure!(
            offer.kind == self.kind() && offer.size == self.size,
            "Хост изменил параметры передачи"
        );
        match &mut self.payload {
            Payload::Png(data) => channel.upload(
                offer,
                PngUpload {
                    remaining: data,
                    current: png_current,
                },
            ),
            Payload::File(file) => {
                ensure!(
                    file.metadata()?.len() == self.size,
                    "Размер выбранного файла изменился"
                );
                file.rewind()?;
                channel.upload(offer, file)
            }
        }
    }
}

struct TransferWorker {
    channel: ClipboardChannel,
    updates: SyncSender<Update>,
    pending: Vec<Pending>,
    seen_png: HashSet<String>,
    offers: Vec<ClipboardOffer>,
    outage: bool,
    automatic_png: bool,
    clipboard: Arc<Mutex<ClipboardChanges>>,
    clipboard_wake: SyncSender<()>,
}

struct ClipboardWorker {
    channel: ClipboardChannel,
    clipboard: Arc<Mutex<ClipboardChanges>>,
    transfer: Weak<SyncSender<Command>>,
    updates: SyncSender<Update>,
    last_png: Option<PixelDigest>,
    last_text: Option<String>,
    last_text_sequence: Option<u64>,
    last_write: Option<(u64, u64)>,
}

impl ClipboardWorker {
    fn run(mut self, wake: Receiver<()>) {
        while wake.recv().is_ok() && self.channel.is_live() {
            let (request, revision, sequence) = {
                let mut changes = self.clipboard.lock().expect("clipboard changes poisoned");
                (changes.request.take(), changes.revision, changes.sequence)
            };
            let Some(request) = request else { continue };
            if let Err(error) = self.apply(request, revision, sequence)
                && self.channel.is_live()
            {
                let _ = self
                    .updates
                    .try_send(Update::Notice(format!("Общий буфер: {error:#}")));
                let mut changes = self.clipboard.lock().expect("clipboard changes poisoned");
                if changes.revision == revision {
                    changes.outgoing_png = Some(OutgoingPng::Clear);
                    changes.sequence = None; // A later focus event may retry a failed read.
                }
            }
            self.clipboard
                .lock()
                .expect("clipboard changes poisoned")
                .observed_revision = revision;
            if let Some(transfer) = self.transfer.upgrade() {
                let _ = transfer.try_send(Command::ClipboardChanged);
            } else {
                break;
            }
        }
    }

    fn can_write(&self, revision: u64, sequence: Option<u64>) -> bool {
        if !self.channel.is_live()
            || self
                .clipboard
                .lock()
                .expect("clipboard changes poisoned")
                .revision
                != revision
        {
            return false;
        }
        let current = clipboard_sequence();
        sequence.is_none_or(|previous| {
            current == Some(previous)
                || self
                    .last_write
                    .is_some_and(|(from, to)| from == previous && current == Some(to))
        })
    }

    fn record_write(&mut self, revision: u64, previous: Option<u64>) -> Option<u64> {
        let sequence = clipboard_sequence();
        self.last_write = previous.zip(sequence);
        let mut changes = self.clipboard.lock().expect("clipboard changes poisoned");
        if changes.revision == revision {
            changes.sequence = sequence;
        }
        sequence
    }

    fn apply(
        &mut self,
        request: ClipboardRequest,
        revision: u64,
        sequence: Option<u64>,
    ) -> Result<()> {
        match request {
            ClipboardRequest::ReadLocal => self.read_local(revision),
            ClipboardRequest::WriteText(text) => {
                if self.last_text.as_ref() != Some(&text)
                    || sequence.is_none()
                    || self.last_text_sequence != sequence
                {
                    let mut clipboard = arboard::Clipboard::new()?;
                    if self.can_write(revision, sequence) {
                        clipboard.set_text(text.clone())?;
                        self.last_text_sequence = self.record_write(revision, sequence);
                        self.last_text = Some(text);
                        self.last_png = None;
                    }
                }
                Ok(())
            }
            ClipboardRequest::WritePng(png) => {
                if let Some(digest) = write_png(&png, || self.can_write(revision, sequence))
                    .context("Не удалось принять изображение в буфер обмена")?
                {
                    self.last_text_sequence = self.record_write(revision, sequence);
                    self.last_png = Some(digest);
                    self.last_text = None;
                }
                Ok(())
            }
        }
    }

    fn read_local(&mut self, revision: u64) -> Result<()> {
        let text = match arboard::Clipboard::new()?.get_text() {
            Ok(text) if !text.is_empty() && text.len() <= extensions::CLIPBOARD_LIMIT => Some(text),
            Ok(_) | Err(arboard::Error::ContentNotAvailable) => None,
            Err(error) => return Err(error.into()),
        };
        let sequence = clipboard_sequence();
        {
            let mut changes = self.clipboard.lock().expect("clipboard changes poisoned");
            if changes.revision != revision {
                return Ok(());
            }
            self.last_text_sequence = sequence;
            if self.last_text != text || changes.local_text.is_some() {
                changes.local_text = text.clone().map(|text| (revision, text));
                self.last_text = text;
            }
        }
        let (sequence, image) = read_png(self.last_png)?;
        let mut changes = self.clipboard.lock().expect("clipboard changes poisoned");
        if changes.revision == revision {
            changes.sequence = sequence;
            match image {
                ClipboardImage::New(png, digest) => {
                    changes.outgoing_png = Some(OutgoingPng::Replace(png));
                    self.last_png = Some(digest);
                }
                ClipboardImage::Empty => {
                    changes.outgoing_png = Some(OutgoingPng::Clear);
                    self.last_png = None;
                }
                ClipboardImage::Unchanged => {}
            }
        }
        Ok(())
    }
}

impl TransferWorker {
    fn notify(&self, text: String) {
        let _ = self.updates.try_send(Update::Notice(text));
    }

    fn run(mut self, commands: Receiver<Command>) {
        let mut next_poll = Instant::now();
        let mut period = POLL_PERIOD;
        while self.channel.is_live() {
            if let Err(error) = self.sync_clipboard()
                && self.channel.is_live()
            {
                self.notify(format!("Общий буфер: {error:#}"));
            }
            if Instant::now() >= next_poll {
                let before = self.offers.clone();
                match self.refresh() {
                    Ok(()) => self.outage = false,
                    Err(err) if !self.outage => {
                        self.outage = true;
                        if self.channel.is_live() {
                            self.notify(format!("Общий буфер: {err}"));
                        }
                    }
                    Err(_) => {}
                }
                period = next_period(period, self.offers != before || !self.pending.is_empty());
                next_poll = Instant::now() + period;
            }
            match commands.recv_timeout(next_poll.saturating_duration_since(Instant::now())) {
                Ok(command) => {
                    if let Err(err) = self.handle(command)
                        && self.channel.is_live()
                    {
                        self.notify(format!("Общий буфер: {err}"));
                    }
                    next_poll = Instant::now();
                    period = POLL_PERIOD;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn handle(&mut self, command: Command) -> Result<()> {
        match command {
            Command::ClipboardChanged => {}
            Command::Offer(source) => {
                let kind = match &source {
                    Source::Png(_) => ClipboardKind::Png,
                    Source::File(_) => ClipboardKind::File,
                };
                ensure!(
                    kind == ClipboardKind::File || self.automatic_png,
                    "Общий буфер выключен"
                );
                if self.pending.iter().any(|queued| queued.kind() == kind) {
                    ensure!(
                        kind == ClipboardKind::Png,
                        "Дождитесь принятия или отклонения предыдущего файла"
                    );
                    self.cancel_png_offer()?;
                }
                let pending = Pending::offer(&self.channel, source)?;
                if kind == ClipboardKind::File {
                    self.notify(format!("Файл «{}» предложен хосту", pending.name));
                }
                self.pending.push(pending);
            }
            Command::Download(offer, path, replace) => {
                ensure!(
                    offer.kind == ClipboardKind::File,
                    "Это вложение не является файлом"
                );
                let path = save_download(
                    &path,
                    |file| self.channel.download(&offer, file),
                    || self.channel.is_live(),
                    replace,
                )?;
                let name = path.file_name().map_or_else(
                    || "Скачивание завершено".into(),
                    |name| format!("Сохранён файл «{}»", display_name(&name.to_string_lossy())),
                );
                self.notify(name);
            }
            Command::Reject(id) => {
                self.channel.reject(&id)?;
                self.pending.retain(|pending| pending.id != id);
                self.notify("Предложение отменено".into());
            }
        }
        Ok(())
    }

    fn cancel_png_offer(&mut self) -> Result<()> {
        if let Some(index) = self
            .pending
            .iter()
            .position(|offer| offer.kind() == ClipboardKind::Png)
        {
            let pending = self.pending.remove(index);
            self.channel.reject(&pending.id)?;
        }
        Ok(())
    }

    fn sync_clipboard(&mut self) -> Result<()> {
        let outgoing = {
            let mut changes = self.clipboard.lock().expect("clipboard changes poisoned");
            changes
                .observed()
                .then(|| changes.outgoing_png.take())
                .flatten()
        };
        match outgoing {
            Some(OutgoingPng::Replace(png)) => self.handle(Command::Offer(Source::Png(png))),
            Some(OutgoingPng::Clear) => self.cancel_png_offer(),
            None => Ok(()),
        }
    }

    fn refresh(&mut self) -> Result<()> {
        let offers = self.channel.offers()?;
        self.seen_png
            .retain(|id| offers.iter().any(|offer| &offer.id == id));
        // Publishing a new snapshot precedes acknowledgements so the menu only uses typed offers.
        if offers != self.offers {
            self.updates.send(Update::Offers(offers.clone()))?;
            self.offers = offers.clone();
        }
        let mut index = 0;
        while index < self.pending.len() {
            let pending = &self.pending[index];
            let offer = offers.iter().find(|offer| offer.id == pending.id);
            match offer {
                Some(offer) if offer.status == ClipboardStatus::Approved => {
                    let png_revision = if pending.kind() == ClipboardKind::Png {
                        let changes = self.clipboard.lock().expect("clipboard changes poisoned");
                        if !changes.observed() || changes.outgoing_png.is_some() {
                            index += 1;
                            continue;
                        }
                        Some((changes.revision, changes.sequence))
                    } else {
                        None
                    };
                    let mut pending = self.pending.remove(index);
                    let is_file = pending.kind() == ClipboardKind::File;
                    let id = pending.id.clone();
                    let mut obsolete = false;
                    if let Err(error) = pending.send(&self.channel, offer, || {
                        let (revision, sequence) = png_revision.expect("PNG upload has a revision");
                        obsolete = sequence
                            .is_some_and(|sequence| clipboard_sequence() != Some(sequence))
                            || self
                                .clipboard
                                .lock()
                                .expect("clipboard changes poisoned")
                                .revision
                                != revision;
                        !obsolete
                    }) {
                        if obsolete {
                            self.channel.reject(&id)?;
                            continue;
                        }
                        if ClipboardChannel::is_busy_error(&error) {
                            self.pending.insert(index, pending);
                            return Ok(());
                        }
                        if self.channel.is_live() {
                            let _ = self.channel.reject(&id);
                        }
                        return Err(error);
                    }
                    if is_file {
                        self.notify("Файл передан хосту".into());
                    }
                }
                Some(_) => index += 1,
                None => {
                    let pending = self.pending.remove(index);
                    if pending.kind() == ClipboardKind::File {
                        self.notify(format!("Предложение файла «{}» закрыто", pending.name));
                    }
                }
            }
        }
        // Only explicit user action can fetch a file. PNG uses the shared clipboard toggle.
        if self.automatic_png
            && let Some(offer) = offers.iter().find(|offer| {
                offer.kind == ClipboardKind::Png
                    && offer.direction == ClipboardDirection::Download
                    && offer.status == ClipboardStatus::Approved
                    && !self.seen_png.contains(&offer.id)
            })
        {
            // GET is single-use. Ensure a malformed PNG cannot retry indefinitely.
            self.seen_png.insert(offer.id.clone());
            let revision = self
                .clipboard
                .lock()
                .expect("clipboard changes poisoned")
                .revision;
            let sequence = clipboard_sequence();
            let mut png = Vec::with_capacity(offer.size as usize);
            if let Err(error) = self.channel.download(offer, &mut png) {
                if ClipboardChannel::is_busy_error(&error) {
                    self.seen_png.remove(&offer.id);
                    return Ok(());
                }
                return Err(error);
            }
            let mut changes = self.clipboard.lock().expect("clipboard changes poisoned");
            if changes.revision == revision {
                changes.request(ClipboardRequest::WritePng(png), sequence);
                let _ = self.clipboard_wake.try_send(());
            }
        }
        Ok(())
    }
}

struct Connection {
    channel: ClipboardChannel,
    commands: Arc<SyncSender<Command>>,
    updates: Receiver<Update>,
    automatic_png: bool,
    clipboard: Arc<Mutex<ClipboardChanges>>,
    clipboard_wake: SyncSender<()>,
}

impl Connection {
    fn start(channel: ClipboardChannel, automatic_png: bool) -> Result<Self> {
        let (commands, incoming) = mpsc::sync_channel(4);
        let commands = Arc::new(commands);
        let (outgoing, updates) = mpsc::sync_channel(2);
        let (clipboard_wake, clipboard_requests) = mpsc::sync_channel(1);
        let clipboard = Arc::new(Mutex::new(ClipboardChanges::default()));
        if automatic_png {
            let worker = ClipboardWorker {
                channel: channel.clone(),
                clipboard: clipboard.clone(),
                transfer: Arc::downgrade(&commands),
                updates: outgoing.clone(),
                last_png: None,
                last_text: None,
                last_text_sequence: None,
                last_write: None,
            };
            thread::Builder::new()
                .name("clipboard-png".into())
                .spawn(move || worker.run(clipboard_requests))?;
        }
        let worker = TransferWorker {
            channel: channel.clone(),
            updates: outgoing,
            pending: Vec::new(),
            seen_png: HashSet::new(),
            offers: Vec::new(),
            outage: false,
            automatic_png,
            clipboard: clipboard.clone(),
            clipboard_wake: clipboard_wake.clone(),
        };
        thread::Builder::new()
            .name("clipboard-transfer".into())
            .spawn(move || worker.run(incoming))?;
        Ok(Self {
            channel,
            commands,
            updates,
            automatic_png,
            clipboard,
            clipboard_wake,
        })
    }

    fn request_clipboard(&self, request: ClipboardRequest) -> Result<()> {
        let sequence = clipboard_sequence();
        if !self
            .clipboard
            .lock()
            .expect("clipboard changes poisoned")
            .request(request, sequence)
        {
            return Ok(());
        }
        match self.clipboard_wake.try_send(()) {
            Ok(()) | Err(TrySendError::Full(())) => Ok(()),
            Err(TrySendError::Disconnected(())) => anyhow::bail!("Канал буфера обмена закрыт"),
        }
    }
}

#[derive(Default)]
pub struct BinaryClipboard {
    connection: Option<Connection>,
    offers: Vec<ClipboardOffer>,
    /// The file dialog that is open, if any.
    dialog: Option<Dialog>,
}

type Choice = Pin<Box<dyn Future<Output = MessageDialogResult> + Send>>;

/// A native dialog the session loop waits for without blocking.
enum Dialog {
    /// What to do with an offer: the buttons' labels in order and the offer.
    Offer(Choice, [String; 3], ClipboardOffer),
    Upload(PickedFile),
    Download(PickedFile, ClipboardOffer),
}

/// Polls a dialog's future once; the dialog wakes nobody, the session loop asks again.
fn poll_once<T>(future: &mut Pin<Box<dyn Future<Output = T> + Send>>) -> Option<T> {
    match future
        .as_mut()
        .poll(&mut TaskContext::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => Some(value),
        Poll::Pending => None,
    }
}

impl BinaryClipboard {
    pub fn connect(&mut self, client: &Client) -> Result<()> {
        if self
            .connection
            .as_ref()
            .is_some_and(|connection| !connection.channel.is_live())
        {
            self.disconnected();
        }
        if self.connection.is_none()
            && let Some(channel) = client.clipboard_channel()
        {
            let automatic_png = client
                .stream()
                .is_some_and(|stream| stream.extensions() & extensions::CLIPBOARD != 0);
            self.connection = Some(Connection::start(channel, automatic_png)?);
        }
        Ok(())
    }

    pub fn disconnected(&mut self) {
        *self = Self::default();
    }

    pub fn handles_automatic_clipboard(&self) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|connection| connection.automatic_png)
    }

    pub fn local_change(&self) -> Result<()> {
        let connection = self
            .connection
            .as_ref()
            .context("Канал буфера обмена закрыт")?;
        connection.request_clipboard(ClipboardRequest::ReadLocal)
    }

    pub fn host_text(&self, text: String) -> Result<()> {
        let connection = self
            .connection
            .as_ref()
            .context("Канал буфера обмена закрыт")?;
        connection.request_clipboard(ClipboardRequest::WriteText(text))
    }

    pub fn pump(&mut self, client: &Client) -> Result<Option<String>> {
        let Some(connection) = self.connection.as_ref() else {
            return Ok(None);
        };
        if !connection.channel.is_live() {
            return Ok(None);
        }
        let mut notice = None;
        for update in connection.updates.try_iter() {
            match update {
                Update::Offers(new) => {
                    if new.iter().any(|offer| {
                        offer.direction == ClipboardDirection::Download
                            && offer.kind == ClipboardKind::File
                            && !self.offers.iter().any(|old| old.id == offer.id)
                    }) {
                        notice =
                            Some("Хост предлагает файл. Ctrl+Shift+Alt+B — общий буфер".into());
                    }
                    self.offers = new;
                }
                Update::Notice(text) => notice = Some(text),
            }
        }
        let text = connection
            .clipboard
            .lock()
            .expect("clipboard changes poisoned")
            .take_local_text();
        if let Some(text) = text
            && let Some(stream) = client.stream()
        {
            stream.set_clipboard(text)?;
        }
        Ok(notice)
    }

    /// Ctrl+Shift+Alt+B: the first file offer and what to do with it, or, with none, the file
    /// to offer the host. The dialog stays open while the stream plays.
    pub fn menu(&mut self, window: &Window) -> Result<()> {
        let connection = self
            .connection
            .as_ref()
            .context("Хост не согласовал обмен файлами")?;
        ensure!(connection.channel.is_live(), "Сеанс обмена буфером закрыт");
        if self.dialog.is_some() {
            return Ok(());
        }
        let files: Vec<_> = self
            .offers
            .iter()
            .filter(|offer| offer.kind == ClipboardKind::File)
            .collect();
        let Some(offer) = files.first() else {
            self.dialog = Some(Dialog::Upload(pick_upload_file(window)));
            return Ok(());
        };
        let name = display_name(&offer.name);
        let mut text = crate::tr(&format!(
            "{} · {} КиБ · {}",
            name,
            offer.size.div_ceil(1024),
            match (offer.direction, offer.status) {
                (ClipboardDirection::Download, _) => "с хоста",
                (ClipboardDirection::Upload, ClipboardStatus::Pending) => "ждёт хост",
                (ClipboardDirection::Upload, ClipboardStatus::Approved) => "принят хостом",
            },
        ));
        if files.len() > 1 {
            text.push('\n');
            text.push_str(&crate::tr(&format!("Ещё предложений: {}", files.len() - 1)));
        }
        let labels = if offer.direction == ClipboardDirection::Download {
            ["Сохранить как…", "Отклонить", "Предложить свой файл…"]
        } else {
            ["Отменить предложение", "Предложить свой файл…", ""]
        }
        .map(crate::tr);
        let buttons = if labels[2].is_empty() {
            MessageButtons::OkCancelCustom(labels[0].clone(), labels[1].clone())
        } else {
            MessageButtons::YesNoCancelCustom(
                labels[0].clone(),
                labels[1].clone(),
                labels[2].clone(),
            )
        };
        let choice = rfd::AsyncMessageDialog::new()
            .set_parent(window)
            .set_level(rfd::MessageLevel::Info)
            .set_title(crate::tr("Общий буфер Rustylight"))
            .set_description(text)
            .set_buttons(buttons)
            .show();
        self.dialog = Some(Dialog::Offer(Box::pin(choice), labels, (*offer).clone()));
        Ok(())
    }

    /// Looks at the open dialog once per pass of the session loop and acts on its answer.
    pub fn poll_dialog(&mut self, window: &Window) -> Result<()> {
        let Some(dialog) = self.dialog.take() else {
            return Ok(());
        };
        let command = match dialog {
            Dialog::Offer(mut choice, labels, offer) => {
                let Some(answer) = poll_once(&mut choice) else {
                    self.dialog = Some(Dialog::Offer(choice, labels, offer));
                    return Ok(());
                };
                let MessageDialogResult::Custom(label) = answer else {
                    // Closed: the offer waits for the next time.
                    return Ok(());
                };
                let save = offer.direction == ClipboardDirection::Download && label == labels[0];
                let reject = (offer.direction == ClipboardDirection::Download
                    && label == labels[1])
                    || (offer.direction == ClipboardDirection::Upload && label == labels[0]);
                if save {
                    let name = display_name(&offer.name);
                    self.dialog = Some(Dialog::Download(
                        pick_download_file(window, &name, &download_name(&offer.name)),
                        offer,
                    ));
                    return Ok(());
                }
                if reject {
                    Command::Reject(offer.id.clone())
                } else {
                    self.dialog = Some(Dialog::Upload(pick_upload_file(window)));
                    return Ok(());
                }
            }
            Dialog::Upload(mut picked) => match poll_once(&mut picked) {
                None => {
                    self.dialog = Some(Dialog::Upload(picked));
                    return Ok(());
                }
                Some(None) => return Ok(()),
                Some(Some(path)) => Command::Offer(Source::File(path)),
            },
            Dialog::Download(mut picked, offer) => match poll_once(&mut picked) {
                None => {
                    self.dialog = Some(Dialog::Download(picked, offer));
                    return Ok(());
                }
                Some(None) => return Ok(()),
                Some(Some(path)) => {
                    // The dialog has already asked whether to replace an existing file.
                    let replace = path.exists();
                    Command::Download(offer, path, replace)
                }
            },
        };
        let connection = self
            .connection
            .as_ref()
            .context("Хост не согласовал обмен файлами")?;
        ensure!(connection.channel.is_live(), "Сеанс обмена буфером закрыт");
        connection
            .commands
            .try_send(command)
            .map_err(|error| match error {
                TrySendError::Full(_) => anyhow::anyhow!("Дождитесь текущей передачи"),
                TrySendError::Disconnected(_) => anyhow::anyhow!("Канал буфера обмена закрыт"),
            })
    }
}

// Strip separators and invisible direction overrides. These names never form a path.
fn safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !matches!(c,
        '/' | '\\' | ':' | '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(160)
        .collect();
    if cleaned.trim().is_empty() {
        "Файл".into()
    } else {
        cleaned
    }
}

/// The host's file name as a name every desktop file system accepts, to start the save dialog.
fn download_name(name: &str) -> String {
    let cleaned: String = safe_name(name)
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    let stem = trimmed
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if trimmed.is_empty() || device {
        "received-file".into()
    } else {
        trimmed.to_owned()
    }
}

fn display_name(name: &str) -> String {
    let clean = safe_name(name);
    let chars = clean.chars().count();
    if chars <= 64 {
        return clean;
    }
    // Preserve the end of long labels, including the file extension.
    clean
        .chars()
        .take(36)
        .chain(std::iter::once('…'))
        .chain(clean.chars().skip(chars - 27))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{IDLE_POLL, POLL_PERIOD, next_period};

    #[test]
    fn the_host_is_asked_for_its_offers_less_often_while_nothing_changes() {
        let mut period = POLL_PERIOD;
        let mut looks = vec![];
        for _ in 0..5 {
            period = next_period(period, false);
            looks.push(period.as_millis());
        }
        assert_eq!(looks, [1500, 3000, 6000, 6000, 6000]);
        assert_eq!(period, IDLE_POLL);
        // A new offer or an upload that waits for approval brings the short period back.
        assert_eq!(next_period(period, true), POLL_PERIOD);
    }

    #[test]
    fn the_save_dialog_starts_with_a_name_the_file_system_accepts() {
        assert_eq!(super::download_name("report 2026.pdf"), "report 2026.pdf");
        assert_eq!(super::download_name("a<b>c?.txt. "), "abc.txt");
        assert_eq!(super::download_name("CON.txt"), "received-file");
        assert_eq!(super::download_name("com1"), "received-file");
        assert_eq!(super::download_name("comet.txt"), "comet.txt");
        assert_eq!(super::download_name("..."), "received-file");
    }

    use super::*;

    #[test]
    fn latest_clipboard_request_wins_but_a_focus_event_cannot_discard_remote_text() {
        let mut changes = ClipboardChanges::default();
        assert!(changes.request(ClipboardRequest::WriteText("host".into()), Some(3)));
        assert!(!changes.request(ClipboardRequest::ReadLocal, Some(3)));
        assert!(
            matches!(changes.request.as_ref(), Some(ClipboardRequest::WriteText(text)) if text == "host")
        );
        assert!(changes.request(ClipboardRequest::ReadLocal, Some(4)));
        assert!(matches!(changes.request, Some(ClipboardRequest::ReadLocal)));
        assert!(!changes.observed());
        changes.observed_revision = changes.revision;
        assert!(changes.observed());
    }

    #[test]
    fn remote_clipboard_content_replaces_unsent_local_payloads() {
        let mut changes = ClipboardChanges {
            local_text: Some((0, "local".into())),
            outgoing_png: Some(OutgoingPng::Replace(vec![1])),
            ..ClipboardChanges::default()
        };
        assert!(changes.request(ClipboardRequest::ReadLocal, Some(3)));
        assert!(changes.request(ClipboardRequest::WritePng(vec![2]), Some(3)));
        assert!(
            matches!(changes.request, Some(ClipboardRequest::WritePng(ref png)) if png.as_slice() == [2])
        );
        assert!(changes.local_text.is_none());
        assert!(matches!(changes.outgoing_png, Some(OutgoingPng::Clear)));
        assert!(!changes.observed());
    }

    #[test]
    fn a_new_local_change_hides_text_until_the_new_copy_has_been_read() {
        let mut changes = ClipboardChanges {
            local_text: Some((0, "old".into())),
            ..ClipboardChanges::default()
        };
        assert!(changes.request(ClipboardRequest::ReadLocal, Some(3)));
        assert!(changes.take_local_text().is_none());
        changes.local_text = Some((changes.revision, "new".into()));
        assert_eq!(changes.take_local_text().as_deref(), Some("new"));
        assert!(changes.take_local_text().is_none());
    }

    #[test]
    fn png_upload_stops_reading_when_clipboard_changes_mid_transfer() {
        let latest = std::cell::Cell::new(true);
        let mut upload = PngUpload {
            remaining: &[1, 2],
            current: || latest.get(),
        };
        let mut chunk = [0];
        upload.read_exact(&mut chunk).unwrap();
        assert_eq!(chunk, [1]);
        latest.set(false);
        assert!(upload.read_exact(&mut chunk).is_err());
        assert_eq!(upload.remaining, &[2]);
    }

    #[test]
    fn offer_labels_remove_multiline_and_direction_overrides() {
        assert_eq!(display_name("report\u{202e}exe.\n"), "reportexe.");
        assert_eq!(display_name("\0\u{200e}"), "Файл");
        assert_eq!(display_name(&"я".repeat(100)).chars().count(), 64);
        assert!(display_name(&format!("{}.bin", "я".repeat(100))).ends_with(".bin"));
    }
}
