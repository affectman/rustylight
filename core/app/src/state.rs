//! What the client keeps between runs — its identity, the computers it paired with, the last
//! session — and what it knows about the computer it is talking to now.
use crate::Profile;
use crate::StreamOptions;
use anyhow::{Result, ensure};
use rustylight_host::{Address, Host, Identity};
use serde::{Deserialize, Serialize};

/// The bit of [`Info::extensions`] with which Rustyshine lets this paired client restart
/// its computer (`/restart`). Not a stream feature: the client never announces it.
const REMOTE_RESTART: u32 = 1 << 7;
/// The bit with which Rustyshine takes this paired client's session reports
/// (`/rustylight/report/v1`). Not a stream feature either.
const CLIENT_REPORTS: u32 = 1 << 9;
/// The bit with which Rustyshine lets this paired client put its computer to sleep
/// (`/sleep`). Not a stream feature either.
const REMOTE_SLEEP: u32 = 1 << 10;

impl Info {
    /// The host restarts its computer when this paired client asks.
    pub fn offers_restart(&self) -> bool {
        self.paired && self.extensions & REMOTE_RESTART != 0
    }

    /// The host puts its computer to sleep when this paired client asks.
    pub fn offers_sleep(&self) -> bool {
        self.paired && self.extensions & REMOTE_SLEEP != 0
    }

    /// The host keeps the session reports this paired client sends it.
    pub fn offers_reports(&self) -> bool {
        self.paired && self.extensions & CLIENT_REPORTS != 0
    }
}

#[derive(Serialize, Clone)]
pub struct Info {
    pub address: String,
    pub name: String,
    pub id: String,
    pub hevc: bool,
    pub busy: bool,
    pub paired: bool,
    pub current_game: i32,
    pub sunshine: bool,
    pub utf8_text: bool,
    pub codec_modes: u32,
    pub mac: Option<[u8; 6]>,
    pub max_audio_channels: u8,
    /// Rustyshine extensions this host offers (`extensions::*`).
    pub extensions: u32,
    /// Rustyshine: another paired device is running the current game.
    pub session_elsewhere: bool,
    /// Rustyshine: remote panel origin for QR pairing (unpaired hosts only).
    pub panel: Option<String>,
}

pub struct HostStatus {
    pub name: String,
    pub address: String,
    pub info: Option<Info>,
    pub error: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Trusted {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) address: String,
    pub(crate) cert: Vec<u8>,
    #[serde(default)]
    pub(crate) mac: Option<[u8; 6]>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Remembered {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) address: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct State {
    pub(crate) identity: Identity,
    pub(crate) hosts: Vec<Trusted>,
    pub(crate) last: Option<(String, i32, Profile)>,
    #[serde(default)]
    pub(crate) remembered: Vec<Remembered>,
    #[serde(default)]
    pub(crate) profile: Profile,
    #[serde(default)]
    pub(crate) record_metrics: bool,
    #[serde(default)]
    pub(crate) last_options: StreamOptions,
    #[serde(default)]
    pub(crate) host_names: std::collections::BTreeMap<String, String>,
}

#[derive(Clone)]
pub(crate) struct Selected {
    pub(crate) address: Address,
    pub(crate) info: Info,
    pub(crate) host: Host,
}

impl State {
    pub(crate) fn address_id(&self, address: &str) -> Option<&str> {
        self.hosts
            .iter()
            .find(|h| h.address == address)
            .map(|h| h.id.as_str())
            .or_else(|| {
                self.remembered
                    .iter()
                    .find(|h| h.address == address)
                    .map(|h| h.id.as_str())
            })
    }

    pub(crate) fn lookup(&self, address: &str) -> Result<Selected> {
        let address: Address = address.trim().parse()?;
        let canonical = address.to_string();
        let known = self.hosts.iter().find(|h| {
            h.address == canonical
                || self
                    .remembered
                    .iter()
                    .any(|endpoint| endpoint.address == canonical && endpoint.id == h.id)
        });
        let mut trusted = known;
        let make_host = |entry: Option<&Trusted>| {
            Host::new(
                address.clone(),
                self.identity.clone(),
                entry.map(|h| h.cert.clone()),
            )
        };
        let mut host = make_host(known)?;
        let mut info = host.info()?;
        if known.is_none() {
            trusted = self.hosts.iter().find(|h| h.id == info.id);
            if trusted.is_some() {
                host = make_host(trusted)?;
                info = host.info()?;
            }
        }
        if let Some(saved) = trusted {
            ensure!(
                saved.id == info.id,
                "Идентификатор хоста изменился. Проверьте компьютер перед новым сопряжением."
            );
        }
        let info = Info {
            address: canonical,
            name: self.host_names.get(&info.id).cloned().unwrap_or(info.name),
            id: info.id,
            busy: info.busy,
            hevc: info.hevc,
            paired: trusted.is_some() && info.paired,
            current_game: info.current_game,
            sunshine: info.sunshine,
            utf8_text: info.utf8_text,
            codec_modes: info.codec_modes,
            mac: info.mac,
            max_audio_channels: info.max_audio_channels,
            extensions: info.extensions,
            session_elsewhere: info.session_elsewhere,
            panel: info.panel,
        };
        Ok(Selected {
            address,
            host,
            info,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The three bits stand in Rustyshine's extension contract, the file `rustylight-stream`
    /// checks its own extensions against (see `core/stream/src/extensions/contract.rs`).
    #[test]
    fn the_restart_report_and_sleep_bits_follow_the_contract() {
        let path = std::env::var("RUSTYSHINE_CONTRACT").unwrap_or_else(|_| {
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../stream/tests/rustyshine-extensions-contract.json"
            )
            .into()
        });
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let file: serde_json::Value = serde_json::from_str(&text).unwrap();
        let bit = |name: &str| 1u32 << file["capability_bits"][name].as_u64().unwrap();
        assert_eq!(bit("remote_restart"), REMOTE_RESTART);
        assert_eq!(bit("client_reports"), CLIENT_REPORTS);
        assert_eq!(bit("remote_sleep"), REMOTE_SLEEP);
    }

    /// The packages that keep their own copy of the version carry the workspace's: the
    /// macOS bundle (the DMG built on Windows copies Info.plist as it is) and the webOS app.
    /// scripts/release/bump-version.ps1 writes all of them.
    #[test]
    fn the_packages_carry_the_workspace_version() {
        let read = |path: &str| {
            let path = format!("{}/../../{path}", env!("CARGO_MANIFEST_DIR"));
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
        };
        let version = env!("CARGO_PKG_VERSION");
        let plist = read("clients/desktop/packaging/macos/Info.plist");
        assert!(
            plist.contains(&format!(
                "<key>CFBundleShortVersionString</key><string>{version}</string>"
            )),
            "Info.plist is not at {version}"
        );
        let appinfo: serde_json::Value =
            serde_json::from_str(&read("clients/webos/packaging/appinfo.json")).unwrap();
        assert_eq!(appinfo["version"], version, "appinfo.json");
    }
}
