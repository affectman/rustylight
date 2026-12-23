//! Whether a newer Rustylight was released. Once a day, when the launcher starts, it asks
//! GitHub for the latest release of Rustylight: the same request a browser makes for the
//! releases page, without data of this computer. A newer version is named on the home
//! page; "Open the release" in About downloads the installer of this system. Nothing
//! installs by itself. `RUSTYLIGHT_UPDATE_FEED` (at build or run time) points elsewhere.
use anyhow::{Context, Result, ensure};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use url::Url;

/// GitHub's record of the latest release, with its notes: tens of kilobytes.
const MAX_BODY: usize = 1024 * 1024;
const FETCH_OUTPUT_LIMIT: usize = MAX_BODY + 5;
const LATEST: &str = "https://api.github.com/repos/affectman/rustylight/releases/latest";
/// How often the launcher asks by itself.
pub const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

pub struct Release {
    pub version: Version,
    /// What "Open the release" opens: the installer of this system, else the release page.
    pub url: Url,
}

/// A feed of our own: the version and where to get it.
#[derive(Deserialize)]
struct FeedRelease {
    version: String,
    url: String,
}

/// GitHub's record of a release.
#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

/// The file of a release this system installs from.
fn installer() -> &'static str {
    if cfg!(target_os = "macos") {
        "Rustylight-macos-arm64.dmg"
    } else if cfg!(target_os = "linux") {
        "Rustylight-linux-x64.AppImage"
    } else {
        "Rustylight-windows-x64.msi"
    }
}

pub fn configured_feed() -> Result<Option<Url>> {
    let feed = std::env::var("RUSTYLIGHT_UPDATE_FEED")
        .ok()
        .or_else(|| option_env!("RUSTYLIGHT_UPDATE_FEED").map(str::to_owned))
        .unwrap_or_else(|| LATEST.to_owned());
    // An empty feed turns the check off.
    if feed.is_empty() {
        return Ok(None);
    }
    parse_public_url(&feed).map(Some)
}

pub fn check(feed: &Url) -> Result<Option<Release>> {
    check_with(feed, &Version::parse(env!("CARGO_PKG_VERSION"))?, fetch)
}

fn check_with(
    feed: &Url,
    current: &Version,
    fetch: impl FnOnce(&Url) -> Result<Vec<u8>>,
) -> Result<Option<Release>> {
    parse_release(&fetch(feed)?, current)
}

fn parse_release(body: &[u8], current: &Version) -> Result<Option<Release>> {
    ensure!(body.len() <= MAX_BODY, "The update response is too large.");
    let (version, url) = match serde_json::from_slice::<GithubRelease>(body) {
        Ok(release) => {
            if release.prerelease || release.draft {
                return Ok(None);
            }
            let download = release
                .assets
                .iter()
                .find(|asset| asset.name == installer())
                .map(|asset| asset.browser_download_url.clone());
            (
                release.tag_name.trim_start_matches('v').to_owned(),
                download.unwrap_or(release.html_url),
            )
        }
        Err(_) => {
            let feed: FeedRelease =
                serde_json::from_slice(body).context("Invalid update response.")?;
            (feed.version, feed.url)
        }
    };
    let version = Version::parse(&version).context("Invalid version in update response.")?;
    let url = parse_public_url(&url)?;
    Ok(version
        .cmp_precedence(current)
        .is_gt()
        .then_some(Release { version, url }))
}

fn parse_public_url(raw: &str) -> Result<Url> {
    ensure!(
        raw.len() <= 2048 && !raw.chars().any(|ch| ch.is_control() || ch.is_whitespace()),
        "Invalid update URL."
    );
    let url = Url::parse(raw).context("Invalid update URL.")?;
    ensure!(
        url.scheme() == "https"
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none(),
        "Updates require an HTTPS URL without credentials or query parameters."
    );
    Ok(url)
}

fn fetch(url: &Url) -> Result<Vec<u8>> {
    let curl = system_curl()?;
    // Ubuntu comes with wget and without curl.
    #[cfg(target_os = "linux")]
    if !curl.exists() {
        return output(wget(url));
    }
    let mut command = Command::new(curl);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.args([
        "--disable",
        "--silent",
        "--globoff",
        "--proto",
        "=https",
        "--connect-timeout",
        "4",
        "--max-time",
        "12",
        "--max-filesize",
        &MAX_BODY.to_string(),
        "--header",
        "Accept: application/vnd.github+json",
        "--user-agent",
        "Rustylight",
        "--write-out",
        "\\n%{response_code}",
        "--url",
        url.as_str(),
    ]);
    Ok(split_http_response(&output(command)?)?.to_vec())
}

/// Prints the body of `url`; any answer but a successful one ends it with an error.
#[cfg(target_os = "linux")]
fn wget(url: &Url) -> Command {
    let mut command = Command::new("/usr/bin/wget");
    command.args([
        "--no-config",
        "--quiet",
        "--tries=1",
        "--timeout=4",
        "--max-redirect=0",
        "--header=Accept: application/vnd.github+json",
        "--user-agent=Rustylight",
        "--output-document=-",
        url.as_str(),
    ]);
    command
}

/// What the command prints, up to a limit.
fn output(mut command: Command) -> Result<Vec<u8>> {
    let mut child = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .context("Could not start the HTTPS update check.")?;
    let mut response = Vec::new();
    let read = child
        .stdout
        .take()
        .expect("stdout is piped")
        .take(FETCH_OUTPUT_LIMIT as u64)
        .read_to_end(&mut response);
    if read.is_err() || response.len() >= FETCH_OUTPUT_LIMIT {
        // Dropping the pipe before waiting also bounds bodies without Content-Length.
        let _ = child.kill();
    }
    let status = child.wait()?;
    read.context("Could not read the update response.")?;
    ensure!(
        response.len() < FETCH_OUTPUT_LIMIT,
        "The update response is too large."
    );
    ensure!(status.success(), "HTTPS update check failed ({status}).");
    Ok(response)
}

fn split_http_response(response: &[u8]) -> Result<&[u8]> {
    let trailer = response
        .len()
        .checked_sub(4)
        .context("Missing update HTTP status.")?;
    let (body, status) = response.split_at(trailer);
    let [b'\n', a, b, c] = status else {
        anyhow::bail!("Missing update HTTP status.");
    };
    ensure!(
        *a == b'2' && b.is_ascii_digit() && c.is_ascii_digit(),
        "The update feed did not return a successful HTTP status."
    );
    Ok(body)
}

fn system_curl() -> Result<PathBuf> {
    #[cfg(windows)]
    {
        Ok(windows_root()?.join("System32").join("curl.exe"))
    }
    #[cfg(unix)]
    {
        Ok(PathBuf::from("/usr/bin/curl"))
    }
}

#[cfg(windows)]
fn windows_root() -> Result<PathBuf> {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|directory| directory.is_absolute())
        .context("Cannot locate Windows system utilities.")
}

pub fn open_release(release: &Release) -> Result<()> {
    #[cfg(windows)]
    let browser = windows_root()?.join("explorer.exe");
    #[cfg(target_os = "macos")]
    let browser = "/usr/bin/open";
    #[cfg(target_os = "linux")]
    let browser = "/usr/bin/xdg-open";
    Command::new(browser).arg(release.url.as_str()).spawn()?;
    Ok(())
}

/// When the launcher last got an answer and last tried by itself, and whether the user
/// turned that off. Kept next to the settings in `updates.json`.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Daily {
    pub checked_unix: u64,
    pub tried_unix: u64,
    pub off: bool,
}

/// After a look that failed (no network yet at the start), the next comes an hour later.
const RETRY: Duration = Duration::from_secs(60 * 60);

fn unix(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

impl Daily {
    fn path() -> Result<PathBuf> {
        Ok(crate::config::store::directory()?.join("updates.json"))
    }

    pub fn load() -> Self {
        Self::path()
            .ok()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_vec(self)?)?;
        Ok(())
    }

    /// Whether the launcher asks now: on, a day since the last answer and an hour since the
    /// last try. A clock set back makes it due.
    pub fn due(&self, now: SystemTime) -> bool {
        let now = unix(now);
        let waited = |since: u64, wait: Duration| {
            now.checked_sub(since)
                .is_none_or(|passed| passed >= wait.as_secs())
        };
        !self.off && waited(self.checked_unix, EVERY) && waited(self.tried_unix, RETRY)
    }

    /// The launcher asked; `checked` follows once GitHub answered.
    pub fn tried(&mut self, now: SystemTime) {
        self.tried_unix = unix(now);
    }

    pub fn checked(&mut self, now: SystemTime) {
        self.checked_unix = unix(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_uses_the_configured_https_feed_and_compares_semver() {
        let url = parse_public_url("https://dist.example.test/release.json").unwrap();
        let current = Version::parse("1.2.0").unwrap();
        let release = check_with(&url, &current, |requested| {
            assert_eq!(requested, &url);
            Ok(br#"{"version":"1.3.0","url":"https://dist.example.test/1.3.0"}"#.to_vec())
        })
        .unwrap()
        .unwrap();
        assert_eq!(release.version.to_string(), "1.3.0");
        assert_eq!(release.url.as_str(), "https://dist.example.test/1.3.0");
        assert!(
            parse_release(
                br#"{"version":"1.2.0+repack","url":"https://dist.example.test/v1"}"#,
                &current
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn a_github_release_offers_the_installer_of_this_system() {
        let record = |tag: &str, prerelease: bool| {
            serde_json::json!({
                "tag_name": tag,
                "html_url": format!("https://github.com/affectman/rustylight/releases/tag/{tag}"),
                "prerelease": prerelease,
                "body": "notes",
                "assets": [
                    {"name": "Rustylight-windows-x64.msi", "browser_download_url": "https://github.com/a/Rustylight-windows-x64.msi"},
                    {"name": "Rustylight-macos-arm64.dmg", "browser_download_url": "https://github.com/a/Rustylight-macos-arm64.dmg"},
                    {"name": "Rustylight-linux-x64.AppImage", "browser_download_url": "https://github.com/a/Rustylight-linux-x64.AppImage"},
                ]
            })
            .to_string()
        };
        let current = Version::parse("1.8.0").unwrap();
        let found = parse_release(record("v1.9.0", false).as_bytes(), &current)
            .unwrap()
            .unwrap();
        assert_eq!(found.version.to_string(), "1.9.0");
        assert!(found.url.as_str().ends_with(installer()));
        assert!(
            parse_release(record("v1.8.0", false).as_bytes(), &current)
                .unwrap()
                .is_none()
        );
        assert!(
            parse_release(record("v2.0.0", true).as_bytes(), &current)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn the_launcher_asks_once_a_day_unless_turned_off() {
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let mut daily = Daily::default();
        assert!(daily.due(now));
        daily.tried(now);
        daily.checked(now);
        assert!(!daily.due(now + Duration::from_secs(3600)));
        assert!(daily.due(now + EVERY));
        daily.off = true;
        assert!(!daily.due(now + EVERY * 2));
    }

    #[test]
    fn a_look_without_an_answer_is_tried_again_an_hour_later() {
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let mut daily = Daily::default();
        daily.tried(now);
        assert!(!daily.due(now + RETRY / 2));
        assert!(daily.due(now + RETRY));
        // A clock set back does not stop the look.
        daily.checked(now);
        assert!(daily.due(now - EVERY));
        // A file of an earlier version has no time of a try.
        let old: Daily =
            serde_json::from_str(r#"{"checked_unix":1800000000,"off":false}"#).unwrap();
        assert!(!old.due(now + RETRY) && old.due(now + EVERY));
    }

    #[test]
    fn invalid_feed_data_and_non_https_urls_are_rejected() {
        for raw in [
            "http://dist.example.test",
            "https://token@dist.example.test",
            "https://dist.example.test?token=something",
        ] {
            assert!(parse_public_url(raw).is_err());
        }
        let current = Version::parse("1.0.0").unwrap();
        assert!(
            parse_release(br#"{"version":"2.0.0","url":"file:///new.exe"}"#, &current).is_err()
        );
        assert!(parse_release(&vec![b' '; MAX_BODY + 1], &current).is_err());
        assert!(split_http_response(b"{}\n301").is_err());
        assert_eq!(split_http_response(b"{}\n200").unwrap(), b"{}");
    }
}
