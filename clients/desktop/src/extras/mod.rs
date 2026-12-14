//! Rustyshine extensions inside the stream window: shared clipboard, host monitor
//! selection and the microphone. Everything is a no-op when the host did not enable it.
#[cfg(any(windows, target_os = "macos"))]
pub mod binary_clipboard;
#[cfg(any(windows, target_os = "macos", test))]
pub mod clipboard_platform;
pub mod discord;

use crate::media::microphone::Microphone;
use anyhow::Result;
use rustylight_app::{Client, HostDisplay, extensions as ext};
use sdl2::{AudioSubsystem, VideoSubsystem};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Extras {
    /// Text last exchanged with the host, so neither side echoes it back.
    clipboard: Option<String>,
    /// Host text that arrived while another window was in front, with the local clipboard's
    /// change counter at that moment: the host does not replace what the user copies elsewhere.
    pending_host: Option<(String, Option<u64>)>,
    displays: Vec<HostDisplay>,
    microphone: Option<Microphone>,
    notice: Option<(String, Instant)>,
    #[cfg(any(windows, target_os = "macos"))]
    binary_clipboard: crate::extras::binary_clipboard::BinaryClipboard,
}

/// The local clipboard's change counter, where the platform has one.
fn local_sequence() -> Option<u64> {
    #[cfg(any(windows, target_os = "macos"))]
    return crate::extras::clipboard_platform::clipboard_sequence();
    #[cfg(not(any(windows, target_os = "macos")))]
    None
}

/// The same text apart from line endings: Windows turns "\n" into "\r\n" on its clipboard,
/// and that copy must not go back to the host as new text.
fn same_text(a: &str, b: &str) -> bool {
    a == b || a.replace("\r\n", "\n") == b.replace("\r\n", "\n")
}

fn enabled(client: &Client, bit: u32) -> bool {
    client
        .stream()
        .is_some_and(|stream| stream.extensions() & bit != 0)
}

impl Extras {
    /// The local clipboard changed or the window regained focus: offer it to the host.
    pub fn local_clipboard(&mut self, client: &Client, video: &VideoSubsystem, focused: bool) {
        if !focused || !enabled(client, ext::CLIPBOARD) {
            return;
        }
        // Back in the stream: the host's copy from meanwhile applies unless the user copied
        // something else locally since, which then goes to the host below.
        if let Some((text, sequence)) = self.pending_host.take()
            && sequence == local_sequence()
        {
            self.apply_host_clipboard(video, text);
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            if let Err(error) = self.binary_clipboard.connect(client) {
                self.notify(format!("Общий буфер: {error}"));
            }
            if self.binary_clipboard.handles_automatic_clipboard() {
                if let Err(error) = self.binary_clipboard.local_change() {
                    self.notify(format!("Общий буфер: {error}"));
                }
                return;
            }
        }
        let clipboard = video.clipboard();
        if !clipboard.has_clipboard_text() {
            return;
        }
        let Ok(text) = clipboard.clipboard_text() else {
            return;
        };
        if text.is_empty()
            || text.len() > ext::CLIPBOARD_LIMIT
            || self
                .clipboard
                .as_deref()
                .is_some_and(|last| same_text(last, &text))
        {
            return;
        }
        if let Some(stream) = client.stream()
            && stream.set_clipboard(text.clone()).is_ok()
        {
            self.clipboard = Some(text);
        }
    }

    /// Text copied on the host. While another window is in front it waits for the stream window
    /// to come back, so the host never replaces what the user is copying elsewhere.
    pub fn host_clipboard(&mut self, video: &VideoSubsystem, text: String, focused: bool) {
        // SDL's text API takes a C string.
        if text.as_bytes().contains(&0) {
            return;
        }
        if !focused {
            self.pending_host = Some((text, local_sequence()));
            return;
        }
        self.apply_host_clipboard(video, text);
    }

    fn apply_host_clipboard(&mut self, video: &VideoSubsystem, text: String) {
        #[cfg(any(windows, target_os = "macos"))]
        if self.binary_clipboard.handles_automatic_clipboard() {
            if let Err(error) = self.binary_clipboard.host_text(text) {
                self.notify(format!("Общий буфер: {error}"));
            }
            return;
        }
        if self.clipboard.as_ref() == Some(&text) {
            return;
        }
        if video.clipboard().set_clipboard_text(&text).is_ok() {
            self.clipboard = Some(text);
        }
    }

    pub fn displays(&mut self, displays: Vec<HostDisplay>) {
        if let Some(active) = displays.iter().find(|d| d.active)
            && self.displays.iter().find(|d| d.active).map(|d| d.id) != Some(active.id)
            && !self.displays.is_empty()
        {
            self.notify(format!(
                "Экран хоста: {} · {}×{} · {} Гц",
                active.name, active.width, active.height, active.hz
            ));
        }
        self.displays = displays;
    }

    /// The monitor the host captures and the one after it, for the stream menu: only when the
    /// host lets the client switch and has more than one.
    pub fn menu_displays(&self, client: &Client) -> Option<(String, String)> {
        if !enabled(client, ext::DISPLAY_SELECT) || self.displays.len() < 2 {
            return None;
        }
        let current = self.displays.iter().position(|d| d.active).unwrap_or(0);
        let next = (current + 1) % self.displays.len();
        Some((
            self.displays[current].name.clone(),
            self.displays[next].name.clone(),
        ))
    }

    /// Whether the microphone is on, when the host takes one: for the stream menu.
    pub fn microphone_offered(&self, client: &Client) -> Option<bool> {
        enabled(client, ext::MICROPHONE).then_some(self.microphone.is_some())
    }

    /// Whether the host takes files and images, for the stream menu.
    pub fn files_offered(&self, client: &Client) -> bool {
        cfg!(any(windows, target_os = "macos")) && enabled(client, ext::CLIPBOARD_BINARY)
    }

    /// Ask the host to capture the monitor after the current one.
    pub fn next_display(&mut self, client: &Client) {
        if !enabled(client, ext::DISPLAY_SELECT) {
            self.notify("Хост не разрешает выбор экрана".into());
            return;
        }
        if self.displays.len() < 2 {
            self.notify("У хоста один активный экран".into());
            return;
        }
        let current = self.displays.iter().position(|d| d.active).unwrap_or(0);
        let next = &self.displays[(current + 1) % self.displays.len()];
        if let Some(stream) = client.stream() {
            let message = match stream.select_display(next.id) {
                Ok(()) => format!("Переключение на «{}»…", next.name),
                Err(error) => format!("Не удалось переключить экран: {error}"),
            };
            self.notify(message);
        }
    }

    pub fn toggle_microphone(&mut self, client: &Client, audio: &AudioSubsystem) {
        if self.microphone.take().is_some() {
            self.notify("Микрофон выключен".into());
            return;
        }
        if !enabled(client, ext::MICROPHONE) {
            self.notify("Микрофон выключен в настройках клиента или не настроен на хосте".into());
            return;
        }
        match Microphone::open(audio) {
            Ok(microphone) => {
                self.microphone = Some(microphone);
                self.notify("Микрофон включён".into());
            }
            Err(error) => self.notify(format!("{error:#}")),
        }
    }

    /// Whether the microphone is on: its packets go out on the session loop's passes.
    pub fn microphone_on(&self) -> bool {
        self.microphone.is_some()
    }

    /// Send captured microphone audio. A lost stream stops the microphone.
    pub fn pump(&mut self, client: &Client) -> Result<()> {
        #[cfg(any(windows, target_os = "macos"))]
        match self
            .binary_clipboard
            .connect(client)
            .and_then(|_| self.binary_clipboard.pump(client))
        {
            Ok(Some(notice)) => self.notify(notice),
            Ok(None) => {}
            Err(error) => self.notify(format!("Общий буфер: {error}")),
        }
        if let (Some(microphone), Some(stream)) = (&mut self.microphone, client.stream())
            && let Err(error) = microphone.pump(stream)
        {
            self.microphone = None;
            self.notify(format!("Микрофон: {error:#}"));
        }
        Ok(())
    }

    /// Stop capture while reconnecting; the user turns it on again.
    pub fn connection_lost(&mut self) {
        self.microphone = None;
        #[cfg(any(windows, target_os = "macos"))]
        self.binary_clipboard.disconnected();
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn file_menu(&mut self, window: &sdl2::video::Window) {
        if let Err(error) = self.binary_clipboard.menu(window) {
            self.notify(format!("Общий буфер: {error}"));
        }
    }

    /// Acts on the answer of an open file dialog; call once per pass of the session loop.
    #[cfg(any(windows, target_os = "macos"))]
    pub fn poll_dialogs(&mut self, window: &sdl2::video::Window) {
        if let Err(error) = self.binary_clipboard.poll_dialog(window) {
            self.notify(format!("Общий буфер: {error}"));
        }
    }

    /// Shows a notice over the stream, in the language the launcher uses.
    pub fn notify(&mut self, text: String) {
        let text = rustylight_launcher::locale::current().message(&text);
        self.notice = Some((text, Instant::now()));
    }

    /// A short message for the overlay, shown for four seconds.
    pub fn notice(&self) -> Option<&str> {
        self.notice
            .as_ref()
            .filter(|(_, at)| at.elapsed() < Duration::from_secs(4))
            .map(|(text, _)| text.as_str())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_windows_line_ending_copy_is_not_new_text() {
        assert!(super::same_text("a\nb", "a\r\nb"));
        assert!(!super::same_text("a\nb", "a b"));
        assert!(!super::same_text("a\nb", "a\n\nb"));
    }
}
