//! What a stream says about itself when it starts: whether the microphone is on, and, in the
//! first sessions, how to open the menu. Neither can be guessed from the picture: the settings
//! only allow the microphone, and the menu opens with a shortcut.
use super::{panel::chord, shell::Shell};
use crate::config::store;
use anyhow::Result;
use rustylight_app::{Client, extensions as ext};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// How long these lines stay: there may be several, and the game is only appearing behind them.
pub(super) const SHOWN: Duration = Duration::from_secs(8);
/// How many sessions start with the line about the menu, unless the menu was opened before.
const MENU_SESSIONS: u32 = 5;
/// What the user has seen, next to the profile.
const FILE: &str = "stream-hints.json";

/// What a stream that has just started, or come back, does about the microphone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Voice {
    /// The settings do not allow it, or the host is not Rustyshine: nothing to say.
    Unavailable,
    /// The user expects it on, but this Rustyshine host does not take one.
    Refused,
    /// Allowed and off: say how to turn it on.
    Off,
    TurnOn,
}

/// `extensions` are the ones the host enabled, `auto` is the user's choice to start with the
/// microphone on. Without that choice nothing here ever starts a capture.
fn voice(extensions: u32, auto: bool) -> Voice {
    match (extensions & ext::MICROPHONE != 0, auto) {
        (true, true) => Voice::TurnOn,
        (true, false) => Voice::Off,
        (false, true) if extensions != 0 => Voice::Refused,
        (false, _) => Voice::Unavailable,
    }
}

/// Turns the microphone on if the user wants it on from the start, and says how it is now.
pub(super) fn microphone(shell: &mut Shell, client: &Client) -> Option<String> {
    let extensions = client.stream().map_or(0, |stream| stream.extensions());
    match voice(extensions, shell.settings.rustyshine.starts_microphone()) {
        Voice::Unavailable => None,
        Voice::Refused => Some("Хост не принимает микрофон".into()),
        Voice::Off => Some(format!("Микрофон выключен. Включить — {}", chord('U'))),
        Voice::TurnOn => Some(match shell.extras.open_microphone(&shell.audio) {
            Ok(()) => format!("Микрофон включён. Выключить — {}", chord('U')),
            Err(error) => format!("{error:#}"),
        }),
    }
}

/// The line about the stream menu, in the first sessions.
pub(super) fn menu(shell: &Shell) -> Option<String> {
    directory(shell)
        .is_some_and(|directory| menu_due(&directory))
        .then(|| format!("Меню трансляции — {}", chord('O')))
}

/// The user has found the menu: the line about it is not needed any more.
pub(super) fn menu_opened(shell: &mut Shell) {
    shell.extras.clear_hints();
    if let Some(directory) = directory(shell) {
        learn_menu(&directory);
    }
}

/// Where the seen hints are kept. A test or a benchmark, which ends by itself, has none: it
/// neither shows the line nor counts as a session of the user.
fn directory(shell: &Shell) -> Option<PathBuf> {
    if shell.run_limit.is_some() {
        return None;
    }
    store::directory().ok()
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Seen {
    menu_sessions: u32,
    menu_opened: bool,
}

impl Seen {
    /// A missing or damaged file only means that the hints are shown again.
    fn load(directory: &Path) -> Self {
        std::fs::read(directory.join(FILE))
            .ok()
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default()
    }

    fn save(&self, directory: &Path) {
        let write = || -> Result<()> {
            std::fs::create_dir_all(directory)?;
            std::fs::write(directory.join(FILE), serde_json::to_vec(self)?)?;
            Ok(())
        };
        if let Err(error) = write() {
            eprintln!("Seen hints not saved: {error:#}");
        }
    }
}

/// Whether this session shows the line about the menu; counts the session if it does.
fn menu_due(directory: &Path) -> bool {
    let mut seen = Seen::load(directory);
    if seen.menu_opened || seen.menu_sessions >= MENU_SESSIONS {
        return false;
    }
    seen.menu_sessions += 1;
    seen.save(directory);
    true
}

fn learn_menu(directory: &Path) {
    let mut seen = Seen::load(directory);
    if !seen.menu_opened {
        seen.menu_opened = true;
        seen.save(directory);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_capture_starts_only_when_the_user_chose_it_and_the_host_takes_it() {
        let with = ext::CLIPBOARD | ext::MICROPHONE;
        assert_eq!(voice(with, true), Voice::TurnOn);
        assert_eq!(voice(with, false), Voice::Off);
        assert_eq!(voice(ext::CLIPBOARD, true), Voice::Refused);
        assert_eq!(voice(ext::CLIPBOARD, false), Voice::Unavailable);
        // Sunshine has no extensions: the settings page already says so.
        assert_eq!(voice(0, true), Voice::Unavailable);
        assert_eq!(voice(0, false), Voice::Unavailable);
    }

    #[test]
    fn the_menu_line_goes_after_a_few_sessions() {
        let directory = tempfile::tempdir().unwrap();
        for _ in 0..MENU_SESSIONS {
            assert!(menu_due(directory.path()));
        }
        assert!(!menu_due(directory.path()));
    }

    #[test]
    fn the_menu_line_goes_once_the_menu_was_opened() {
        let directory = tempfile::tempdir().unwrap();
        assert!(menu_due(directory.path()));
        learn_menu(directory.path());
        assert!(!menu_due(directory.path()));
    }

    #[test]
    fn a_damaged_file_shows_the_line_again() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join(FILE), b"{").unwrap();
        assert!(menu_due(directory.path()));
        assert_eq!(Seen::load(directory.path()).menu_sessions, 1);
    }
}
