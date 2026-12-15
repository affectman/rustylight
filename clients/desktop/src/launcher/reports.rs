//! Sending the session reports this computer keeps to the computers they were recorded
//! on (Rustyshine `CLIENT_REPORTS`), as the Android client does. There a report joins
//! the host's own logs and its diagnostics archive, where a session of a Mac or a PC
//! can be read next to what the host did in the same seconds.
use anyhow::Result;
use rustylight_app::ReportDelivery;
use std::{
    collections::HashSet,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

/// A report written to this recently may belong to a stream that still runs.
const SETTLED: Duration = Duration::from_secs(15);
/// The record that names the computer follows the header.
const HEAD_LINES: usize = 4;

/// What sending came to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Reports their computers took. They are removed here: the computer keeps them now.
    pub sent: usize,
    /// Reports that stay: their computer takes none, or the report does not say which
    /// computer it was recorded on.
    pub kept: usize,
    /// Why a computer was not reached, for the first one that was not.
    pub failure: Option<String>,
}

impl Outcome {
    /// What the settings page says, sentence by sentence: each one is a message of the
    /// catalog, with its number in place.
    pub fn sentences(&self) -> Vec<String> {
        let mut said = Vec::new();
        if self.sent > 0 {
            said.push(format!("Отправлено отчётов: {}.", self.sent));
        }
        if self.kept > 0 {
            said.push(format!(
                "Осталось отчётов: {}. Их компьютер не принимает отчёты или неизвестен.",
                self.kept
            ));
        }
        said.extend(self.failure.clone());
        if said.is_empty() {
            said.push("Отчётов для отправки нет.".to_owned());
        }
        said
    }
}

/// Send every settled report of the folder, the newest first, and remove the ones a
/// computer took. `deliver` hands a report to the computer with an id. After a refusal
/// or a failure the other reports of that computer wait: an unreachable computer would
/// make each of them wait for the connection to time out.
pub fn send(
    directory: &Path,
    now: SystemTime,
    mut deliver: impl FnMut(&str, &[u8]) -> Result<ReportDelivery>,
) -> Outcome {
    let mut outcome = Outcome::default();
    let (mut refusing, mut failed) = (HashSet::new(), HashSet::new());
    for (path, host) in pending(directory, now) {
        let Some(host) = host else {
            outcome.kept += 1;
            continue;
        };
        if refusing.contains(&host) {
            outcome.kept += 1;
            continue;
        }
        if failed.contains(&host) {
            continue;
        }
        let delivered = std::fs::read(&path)
            .map_err(anyhow::Error::from)
            .and_then(|report| deliver(&host, &report));
        match delivered {
            Ok(ReportDelivery::Sent) => {
                if let Err(error) = std::fs::remove_file(&path) {
                    log::warn!("A sent report was not removed: {error}");
                }
                outcome.sent += 1;
            }
            Ok(ReportDelivery::Unsupported) => {
                refusing.insert(host);
                outcome.kept += 1;
            }
            Err(error) => {
                log::warn!("Session report not sent: {error:#}");
                outcome
                    .failure
                    .get_or_insert_with(|| rustylight_app::user_error(&error));
                failed.insert(host);
            }
        }
    }
    outcome
}

/// The settled reports of the folder with the computer each was recorded on, the newest
/// first. The name of a report starts with the second it began.
fn pending(directory: &Path, now: SystemTime) -> Vec<(PathBuf, Option<String>)> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut reports: Vec<_> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            let started: u64 = name
                .strip_prefix("rustylight-")?
                .strip_suffix(".jsonl")?
                .split('-')
                .next()?
                .parse()
                .ok()?;
            let modified = entry.metadata().ok()?.modified().ok()?;
            let settled = now.duration_since(modified).is_ok_and(|age| age >= SETTLED);
            settled.then(|| (started, name, entry.path()))
        })
        .collect();
    reports.sort_by(|a, b| b.cmp(a));
    reports
        .into_iter()
        .map(|(_, _, path)| {
            let host = host_of(&path);
            (path, host)
        })
        .collect()
}

/// The id of the computer a report was recorded on: its `host` record. A report of a
/// client before 1.9 has none.
fn host_of(report: &Path) -> Option<String> {
    let file = std::fs::File::open(report).ok()?;
    BufReader::new(file)
        .lines()
        .take(HEAD_LINES)
        .map_while(std::result::Result::ok)
        .find_map(|line| {
            let record: serde_json::Value = serde_json::from_str(&line).ok()?;
            (record["type"] == "host")
                .then(|| record["host_id"].as_str().map(str::to_owned))
                .flatten()
                .filter(|id| !id.is_empty())
        })
}

/// Send the reports of this computer with its stored profile.
pub fn send_all() -> Vec<String> {
    let outcome = (|| -> Result<Outcome> {
        let directory = crate::player::diagnostics::directory()?;
        let mut client = crate::config::store::load()?;
        Ok(send(&directory, SystemTime::now(), |host, report| {
            client.send_report(host, report)
        }))
    })();
    match outcome {
        Ok(outcome) => outcome.sentences(),
        Err(error) => vec![rustylight_app::user_error(&error)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = r#"{"type":"header","schema_version":1}"#;

    fn report(folder: &Path, started: u64, host: Option<&str>) -> PathBuf {
        let path = folder.join(format!("rustylight-{started}-77-0.jsonl"));
        let mut text = format!("{HEADER}\n");
        if let Some(host) = host {
            text.push_str(&format!("{{\"type\":\"host\",\"host_id\":\"{host}\"}}\n"));
        }
        text.push_str("{\"type\":\"event\",\"event\":\"starting\"}\n");
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn reports_go_to_their_computers_and_what_was_taken_is_removed() {
        let folder = tempfile::tempdir().unwrap();
        let later = SystemTime::now() + Duration::from_secs(60);
        let taken = report(folder.path(), 300, Some("pc-a"));
        let also_taken = report(folder.path(), 100, Some("pc-a"));
        let refused = report(folder.path(), 200, Some("sunshine"));
        let also_refused = report(folder.path(), 150, Some("sunshine"));
        let unknown = report(folder.path(), 250, None);
        std::fs::write(folder.path().join("viewer-last.log"), "not a report").unwrap();
        let mut asked = Vec::new();
        let outcome = send(folder.path(), later, |host, bytes| {
            assert!(bytes.starts_with(HEADER.as_bytes()));
            asked.push(host.to_owned());
            Ok(if host == "pc-a" {
                ReportDelivery::Sent
            } else {
                ReportDelivery::Unsupported
            })
        });
        // The newest first; a computer that takes no reports is asked once.
        assert_eq!(asked, ["pc-a", "sunshine", "pc-a"]);
        assert_eq!(
            outcome,
            Outcome {
                sent: 2,
                kept: 3,
                failure: None
            }
        );
        assert!(!taken.exists() && !also_taken.exists());
        assert!(refused.exists() && also_refused.exists() && unknown.exists());
        assert_eq!(
            outcome.sentences(),
            [
                "Отправлено отчётов: 2.",
                "Осталось отчётов: 3. Их компьютер не принимает отчёты или неизвестен."
            ]
        );
    }

    #[test]
    fn an_unreachable_computer_is_asked_once_and_a_running_session_is_left_alone() {
        let folder = tempfile::tempdir().unwrap();
        let first = report(folder.path(), 300, Some("pc-a"));
        let second = report(folder.path(), 200, Some("pc-a"));
        // Written a moment ago: its stream may still run.
        let now = SystemTime::now();
        let mut asked = 0;
        let nothing = send(folder.path(), now, |_, _| {
            asked += 1;
            Ok(ReportDelivery::Sent)
        });
        assert_eq!(nothing.sentences(), ["Отчётов для отправки нет."]);
        assert_eq!((asked, nothing), (0, Outcome::default()));

        let later = now + Duration::from_secs(60);
        let outcome = send(folder.path(), later, |_, _| {
            asked += 1;
            anyhow::bail!("Компьютер не ответил")
        });
        assert_eq!(asked, 1);
        assert_eq!(outcome.failure.as_deref(), Some("Компьютер не ответил"));
        assert_eq!((outcome.sent, outcome.kept), (0, 0));
        assert!(first.exists() && second.exists());
        assert_eq!(outcome.sentences(), ["Компьютер не ответил"]);
    }
}
