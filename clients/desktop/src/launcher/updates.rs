use anyhow::{Context, Result, ensure};
use semver::Version;
use serde::Deserialize;
use std::{
    io::Read,
    path::PathBuf,
    process::{Command, Stdio},
};
use url::Url;

const MAX_BODY: usize = 64 * 1024;
const FETCH_OUTPUT_LIMIT: usize = MAX_BODY + 5;

pub struct Release {
    pub version: Version,
    pub url: Url,
}

#[derive(Deserialize)]
struct FeedRelease {
    version: String,
    url: String,
}

pub fn configured_feed() -> Result<Option<Url>> {
    let feed = std::env::var("RUSTYLIGHT_UPDATE_FEED")
        .ok()
        .or_else(|| option_env!("RUSTYLIGHT_UPDATE_FEED").map(str::to_owned));
    feed.as_deref().map(parse_public_url).transpose()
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
    let data: FeedRelease = serde_json::from_slice(body).context("Invalid update response.")?;
    let version = Version::parse(&data.version).context("Invalid version in update response.")?;
    let url = parse_public_url(&data.url)?;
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
    let mut command = Command::new(system_curl()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .args([
            "--disable",
            "--silent",
            "--globoff",
            "--proto",
            "=https",
            "--connect-timeout",
            "4",
            "--max-time",
            "8",
            "--max-filesize",
            "65536",
            "--write-out",
            "\\n%{response_code}",
            "--url",
            url.as_str(),
        ])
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
    Ok(split_http_response(&response)?.to_vec())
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
    #[cfg(target_os = "macos")]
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
    Command::new(browser).arg(release.url.as_str()).spawn()?;
    Ok(())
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
