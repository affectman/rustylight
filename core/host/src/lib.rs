//! Blocking Rustyshine discovery, pairing and session control. Call from a worker thread.
mod clipboard;
#[cfg(feature = "discovery")]
mod discovery;
mod http;
mod pairing;
mod wake;
mod xml;

use anyhow::{Context, Result, bail, ensure};
pub use clipboard::{
    ClipboardChannel, ClipboardDirection, ClipboardKind, ClipboardOffer, ClipboardStatus,
};
#[cfg(feature = "discovery")]
pub use discovery::discover;
pub use http::tls_provider;
#[cfg(feature = "discovery")]
use mdns_sd::ScopedIp;

/// Without mDNS (a browser sandbox) no host is ever found; they are added by address.
#[cfg(not(feature = "discovery"))]
pub fn discover(_: std::time::Duration) -> Result<Vec<(String, Address)>> {
    Ok(vec![])
}
pub use pairing::Identity;
use rustls::ClientConfig;
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6, ToSocketAddrs},
    str::FromStr,
    sync::Arc,
    time::Duration,
};
use thiserror::Error;
pub use wake::{parse_mac, wake, wake_at};
use xml::Reply;

const DEFAULT_PORT: u16 = 47989;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
/// A session report of several megabytes over a slow Wi-Fi link.
const REPORT_TIMEOUT: Duration = Duration::from_secs(60);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Error)]
pub enum HostError {
    #[error("Pair this host first")]
    Unpaired,
    #[error("This device's access was revoked. Pair it again in the host panel.")]
    Revoked,
    #[error("The host has an active session. Finish that session on its owning device.")]
    Busy,
    #[error("The previous session has expired. Launch the application again.")]
    Expired,
    #[error("The host certificate changed. Verify the host before pairing again.")]
    CertificateChanged,
    #[error("Could not verify the host's pairing proof. Check the PIN and host.")]
    PairingProof,
    #[error("Host could not initialize display capture or the video encoder")]
    CaptureUnavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Address {
    host: String,
    port: u16,
    scope: u32,
}
impl FromStr for Address {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        let s = s.trim();
        let (host, port) = if let Some(bracketed) = s.strip_prefix('[') {
            let (host, suffix) = bracketed.split_once(']').context("Unclosed IPv6 address")?;
            let port = if suffix.is_empty() {
                DEFAULT_PORT
            } else {
                suffix
                    .strip_prefix(':')
                    .context("Invalid host port")?
                    .parse()?
            };
            ensure!(host.contains(':'), "Expected IPv6 inside brackets");
            (host, port)
        } else if s.bytes().filter(|&b| b == b':').count() == 1 {
            let (host, port) = s.split_once(':').context("Invalid host address")?;
            (host, port.parse().context("Invalid host port")?)
        } else {
            (s, DEFAULT_PORT)
        };
        let (host, scope) = match host.split_once('%') {
            Some((ip, scope)) => {
                let scope = scope
                    .parse::<u32>()
                    .context("Use a numeric IPv6 interface index")?;
                ensure!(
                    scope != 0 && ip.parse::<Ipv6Addr>().is_ok(),
                    "Invalid IPv6 scope"
                );
                (ip, scope)
            }
            None => (host, 0),
        };
        let host = host.strip_suffix('.').unwrap_or(host);
        let ipv6 = host.parse::<Ipv6Addr>().ok();
        ensure!(
            ipv6.is_some()
                || (!host.is_empty()
                    && host.len() <= 253
                    && host.split('.').all(|label| !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-'))),
            "Enter an IP address or hostname, optionally followed by a port"
        );
        ensure!(
            Self::BASE_PORTS.contains(&port),
            "Base port is outside the supported range"
        );
        Ok(Self {
            host: ipv6.map_or_else(|| host.to_ascii_lowercase(), |ip| ip.to_string()),
            port,
            scope,
        })
    }
}
impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.authority(true), self.port)
    }
}

impl Address {
    /// The HTTP base ports a host can use: Rustyshine offsets HTTPS by -5 and RTSP by +21 from it.
    pub const BASE_PORTS: std::ops::RangeInclusive<u16> = 1029..=u16::MAX - 21;

    /// The address as an IP, when it was entered as one rather than as a host name.
    pub fn ip(&self) -> Option<IpAddr> {
        self.host.parse().ok()
    }

    fn authority(&self, include_scope: bool) -> String {
        if include_scope && self.scope != 0 {
            format!("[{}%{}]", self.host, self.scope)
        } else if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        }
    }

    fn endpoints(&self, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        if let Ok(ip) = self.host.parse::<Ipv6Addr>() {
            Ok(vec![SocketAddrV6::new(ip, port, 0, self.scope).into()])
        } else {
            Ok((self.host.as_str(), port).to_socket_addrs()?.collect())
        }
    }

    #[cfg(feature = "discovery")]
    pub(crate) fn discovered(ip: &ScopedIp, port: u16) -> Self {
        let scope = match ip {
            ScopedIp::V6(v6) if v6.addr().is_unicast_link_local() => v6.scope_id().index,
            _ => 0,
        };
        Self {
            host: ip.to_ip_addr().to_string(),
            port,
            scope,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Info {
    pub name: String,
    pub id: String,
    pub hevc: bool,
    pub busy: bool,
    pub paired: bool,
    pub current_game: i32,
    pub codec_modes: u32,
    pub utf8_text: bool,
    pub mac: Option<[u8; 6]>,
    pub sunshine: bool,
    pub max_audio_channels: u8,
    /// Rustyshine extensions the host offers this paired client (`rustylight_stream::extensions`).
    pub extensions: u32,
    /// Rustyshine: another paired device is running the current game.
    pub session_elsewhere: bool,
    /// Rustyshine: the remote panel's HTTPS origin, for QR pairing. Unpaired clients only.
    pub panel: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    pub id: i32,
    pub title: String,
}
pub struct Launch {
    pub url: String,
    pub key: [u8; 16],
    pub key_id: u32,
    pub remote: SocketAddr,
}
#[derive(Clone)]
pub struct Host {
    address: Address,
    identity: Identity,
    tls: Option<Arc<ClientConfig>>,
    pinned_certificate: Option<Vec<u8>>,
}
impl Host {
    pub fn new(address: Address, identity: Identity, pin: Option<Vec<u8>>) -> Result<Self> {
        let tls = pin
            .as_ref()
            .map(|cert| http::tls(&identity, cert.clone()))
            .transpose()?;
        Ok(Self {
            address,
            identity,
            tls,
            pinned_certificate: pin,
        })
    }

    fn call(
        &self,
        tls: Option<&Arc<ClientConfig>>,
        route: &str,
        params: &[(&str, String)],
        timeout: Duration,
    ) -> Result<Reply> {
        Reply::parse(&http::get(
            &self.address,
            tls,
            &self.identity.id,
            route,
            params,
            timeout,
        )?)
    }

    /// [`Self::call`] that ends as soon as `live` turns false.
    fn call_while(
        &self,
        tls: Option<&Arc<ClientConfig>>,
        route: &str,
        params: &[(&str, String)],
        timeout: Duration,
        live: &dyn Fn() -> bool,
    ) -> Result<Reply> {
        let (body, _) = http::get_routed(
            &self.address,
            tls,
            &self.identity.id,
            route,
            params,
            timeout,
            live,
        )?;
        Reply::parse(&body)
    }

    fn private(&self, route: &str, params: &[(&str, String)]) -> Result<Reply> {
        let tls = self.tls.as_ref().ok_or(HostError::Unpaired)?;
        self.call(Some(tls), route, params, REQUEST_TIMEOUT)
    }

    pub fn info(&self) -> Result<Info> {
        match self.call(self.tls.as_ref(), "/serverinfo", &[], REQUEST_TIMEOUT) {
            Ok(reply) => self.info_from(&reply, self.tls.is_some()),
            // Sunshine answers a client it no longer trusts with 401 even for serverinfo over
            // HTTPS. Its plain HTTP serverinfo still answers and shows the host as not paired,
            // so pairing can start again without forgetting the computer first (as Moonlight).
            Err(error)
                if self.tls.is_some()
                    && matches!(error.downcast_ref(), Some(HostError::Revoked)) =>
            {
                let reply = self.call(None, "/serverinfo", &[], REQUEST_TIMEOUT)?;
                self.info_from(&reply, false)
            }
            Err(error) => Err(error),
        }
    }

    /// `trusted`: the reply came over the pinned TLS channel, so its pairing status counts.
    fn info_from(&self, reply: &Reply, trusted: bool) -> Result<Info> {
        let current_game = reply.field("currentgame")?.parse::<i32>()?;
        let state = reply.field("state")?;
        let sunshine = state.starts_with("SUNSHINE_SERVER_");
        let mut codec_modes = reply.field("ServerCodecModeSupport")?.parse::<u32>()?;
        if codec_modes & 0x100 != 0 && reply.field("MaxLumaPixelsHEVC")?.parse::<u64>()? == 0 {
            codec_modes &= !0x100;
        }
        Ok(Info {
            name: reply.field("hostname")?.to_string(),
            id: reply.field("uniqueid")?.to_string(),
            hevc: codec_modes & 0x100 != 0,
            paired: trusted && reply.field("PairStatus")? == "1",
            busy: current_game != 0 || state.ends_with("_BUSY"),
            current_game,
            codec_modes,
            utf8_text: sunshine || reply.optional("RustyshineUtf8Text") == Some("1"),
            mac: reply.optional("mac").and_then(parse_mac),
            sunshine,
            max_audio_channels: if sunshine {
                8
            } else {
                reply
                    .optional("RustyshineMaxAudioChannels")
                    .and_then(|value| value.parse().ok())
                    .filter(|count| matches!(count, 2 | 6 | 8))
                    .unwrap_or(2)
            },
            extensions: if sunshine {
                0
            } else {
                reply
                    .optional("RustyshineExtensions")
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0)
            },
            session_elsewhere: !sunshine
                && reply.optional("RustyshineSessionElsewhere") == Some("1"),
            panel: reply
                .optional("RustyshinePanel")
                .filter(|_| !sunshine)
                .and_then(panel_origin),
        })
    }

    pub fn apps(&self) -> Result<Vec<App>> {
        Ok(self.private("/applist", &[])?.apps)
    }

    pub fn app_asset(&self, app: i32) -> Result<Option<Vec<u8>>> {
        ensure!(app > 0, "Invalid application");
        let tls = self.tls.as_ref().ok_or(HostError::Unpaired)?;
        let body = match http::get(
            &self.address,
            Some(tls),
            &self.identity.id,
            "/appasset",
            &[
                ("appid", app.to_string()),
                ("AssetType", "2".into()),
                ("AssetIdx", "0".into()),
            ],
            REQUEST_TIMEOUT,
        ) {
            Ok(body) => body,
            Err(error)
                if error
                    .downcast_ref::<http::HttpStatus>()
                    .is_some_and(|status| status.0 == 404) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if body.starts_with(b"\x89PNG\r\n\x1a\n") || body.starts_with(b"\xff\xd8\xff") {
            Ok(Some(body))
        } else {
            Reply::parse(&body)?;
            Ok(None)
        }
    }

    pub fn start(
        &self,
        app: i32,
        resume: bool,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<Launch> {
        self.start_with_media(app, resume, (width, height, fps), 2, false, false)
    }

    pub fn start_with_media(
        &self,
        app: i32,
        resume: bool,
        mode: (u32, u32, u32),
        audio_channels: u8,
        local_audio: bool,
        hdr: bool,
    ) -> Result<Launch> {
        self.start_session(app, resume, mode, audio_channels, local_audio, hdr, false)
    }

    /// `takeover` resumes a Rustyshine session another paired device is running.
    #[allow(clippy::too_many_arguments)] // The GameStream launch parameters.
    pub fn start_session(
        &self,
        app: i32,
        resume: bool,
        mode: (u32, u32, u32),
        audio_channels: u8,
        local_audio: bool,
        hdr: bool,
        takeover: bool,
    ) -> Result<Launch> {
        self.start_session_while(
            app,
            resume,
            mode,
            audio_channels,
            local_audio,
            hdr,
            takeover,
            &|| true,
        )
    }

    /// [`Self::start_session`] that ends within a fraction of a second once `live` turns false.
    #[allow(clippy::too_many_arguments)] // The GameStream launch parameters.
    pub fn start_session_while(
        &self,
        app: i32,
        resume: bool,
        mode: (u32, u32, u32),
        audio_channels: u8,
        local_audio: bool,
        hdr: bool,
        takeover: bool,
        live: &dyn Fn() -> bool,
    ) -> Result<Launch> {
        self.request_session(
            app,
            resume,
            mode,
            audio_channels,
            local_audio,
            hdr,
            takeover,
            LAUNCH_TIMEOUT,
            live,
        )
    }

    #[allow(clippy::too_many_arguments)] // The GameStream resume parameters.
    pub fn resume_session_with_timeout(
        &self,
        app: i32,
        mode: (u32, u32, u32),
        audio_channels: u8,
        local_audio: bool,
        hdr: bool,
        timeout: Duration,
        live: &dyn Fn() -> bool,
    ) -> Result<Launch> {
        self.request_session(
            app,
            true,
            mode,
            audio_channels,
            local_audio,
            hdr,
            false,
            timeout.min(LAUNCH_TIMEOUT),
            live,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn request_session(
        &self,
        app: i32,
        resume: bool,
        mode: (u32, u32, u32),
        audio_channels: u8,
        local_audio: bool,
        hdr: bool,
        takeover: bool,
        timeout: Duration,
        live: &dyn Fn() -> bool,
    ) -> Result<Launch> {
        ensure!(
            !takeover || resume,
            "Only a running session can be taken over"
        );
        let (width, height, fps) = mode;
        ensure!(
            app > 0 && width > 0 && height > 0 && fps > 0,
            "Invalid application or stream mode"
        );
        let key = pairing::random::<16>()?;
        let key_id = u32::from_be_bytes(pairing::random()?);
        let route = if resume { "/resume" } else { "/launch" };
        let tls = self.tls.as_ref().ok_or(HostError::Unpaired)?;
        let mask = match audio_channels {
            2 => 0x3,
            6 => 0x3f,
            8 => 0x63f,
            _ => bail!("Unsupported audio channel count"),
        };
        let mut params = vec![
            ("appid", app.to_string()),
            ("mode", format!("{width}x{height}x{fps}")),
            ("rikey", hex::encode(key)),
            ("rikeyid", (key_id as i32).to_string()),
            ("corever", "1".into()),
            ("hdrMode", u8::from(hdr).to_string()),
            ("localAudioPlayMode", u8::from(local_audio).to_string()),
            (
                "surroundAudioInfo",
                ((mask << 16) | u32::from(audio_channels)).to_string(),
            ),
        ];
        match audio_channels {
            6 => params.push(("surroundParams", "642012345".into())),
            8 => params.push(("surroundParams", "85301234567".into())),
            _ => (),
        }
        if takeover {
            params.push(("rsTakeover", "1".into()));
        }
        let (body, peer) = http::get_routed(
            &self.address,
            Some(tls),
            &self.identity.id,
            route,
            &params,
            timeout,
            live,
        )?;
        let reply = Reply::parse(&body)?;
        ensure!(
            reply.field(if resume { "resume" } else { "gamesession" })? == "1",
            "Host refused the session"
        );
        let (url, remote) = session_endpoint(reply.field("sessionUrl0")?, peer)?;
        Ok(Launch {
            url,
            key,
            key_id,
            remote,
        })
    }

    /// Restart the host computer, only after the user explicitly requests it. Rustyshine
    /// offers it with the `REMOTE_RESTART` extension; open programs close without saving.
    pub fn restart(&self) -> Result<()> {
        ensure!(
            self.private("/restart", &[])?.field("restart")? == "1",
            "Host did not confirm the restart"
        );
        Ok(())
    }

    /// Put the host computer to sleep, only after the user explicitly requests it. Rustyshine
    /// offers it with the `REMOTE_SLEEP` extension; it ends this client's session first and
    /// refuses while another device is streaming.
    pub fn sleep(&self) -> Result<()> {
        ensure!(
            self.private("/sleep", &[])?.field("sleep")? == "1",
            "Host did not confirm the sleep"
        );
        Ok(())
    }

    /// Hand a session report to the host (Rustyshine `CLIENT_REPORTS`): JSON Lines, as the
    /// client recorded it. The host keeps it with its logs.
    pub fn send_report(&self, report: &[u8]) -> Result<()> {
        let tls = self.tls.as_ref().ok_or(HostError::Unpaired)?;
        let body = http::post(
            &self.address,
            tls,
            &self.identity.id,
            "/rustylight/report/v1",
            ("application/x-ndjson", report),
            REPORT_TIMEOUT,
        )?;
        ensure!(
            Reply::parse(&body)?.field("report")? == "1",
            "Компьютер не подтвердил получение отчёта"
        );
        Ok(())
    }

    /// End the host application only after the user explicitly requests it.
    pub fn cancel(&self) -> Result<()> {
        ensure!(
            self.private("/cancel", &[])?.field("cancel")? == "1",
            "Host did not confirm session termination"
        );
        Ok(())
    }
}

/// A plain `https://host:port` origin; anything else is ignored.
fn panel_origin(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && raw.len() <= 128)
        .then(|| url.origin().ascii_serialization())
}

fn session_endpoint(raw: &str, mut peer: SocketAddr) -> Result<(String, SocketAddr)> {
    ensure!(
        raw.bytes().all(|byte| !byte.is_ascii_control()),
        "Invalid stream URL"
    );
    let mut url = url::Url::parse(raw)?;
    ensure!(
        matches!(url.scheme(), "rtsp" | "rtspenc")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "Invalid stream URL"
    );
    peer.set_port(
        url.port()
            .filter(|&port| port != 0)
            .context("Missing stream port")?,
    );
    let authority = match peer.ip() {
        std::net::IpAddr::V4(ip) => ip.to_string(),
        std::net::IpAddr::V6(ip) => format!("[{ip}]"),
    };
    url.set_host(Some(&authority))
        .map_err(|_| anyhow::anyhow!("Invalid authenticated stream address"))?;
    Ok((url.into(), peer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wake::wake_targets;
    use std::net::Ipv4Addr;

    #[test]
    fn wake_reaches_every_local_network_and_the_last_address() {
        let targets = wake_targets(
            [
                (
                    Ipv4Addr::new(192, 168, 1, 20),
                    Ipv4Addr::new(255, 255, 255, 0),
                ),
                (
                    Ipv4Addr::new(10, 8, 0, 2),
                    Ipv4Addr::new(255, 255, 255, 254),
                ),
            ],
            Some("192.168.1.10".parse().unwrap()),
        );
        let expected: Vec<SocketAddr> = [
            "255.255.255.255:9",
            "255.255.255.255:7",
            "192.168.1.255:9",
            "192.168.1.255:7",
            "192.168.1.10:9",
            "192.168.1.10:7",
        ]
        .iter()
        .map(|target| target.parse().unwrap())
        .collect();
        assert_eq!(targets, expected);
    }

    #[test]
    fn panel_origin_accepts_only_a_plain_https_origin() {
        assert_eq!(
            panel_origin("https://host.lan:47990").as_deref(),
            Some("https://host.lan:47990")
        );
        for raw in [
            "http://host.lan:47990",
            "https://user@host.lan",
            "https://host.lan/x",
            "https://host.lan/#/pair",
            "javascript:alert(1)",
        ] {
            assert_eq!(panel_origin(raw), None, "{raw}");
        }
    }

    #[test]
    fn a_cancelled_request_ends_while_the_host_is_silent() -> Result<()> {
        // A host that accepts the connection and then never answers, like one that waits for
        // the PIN or starts a slow game.
        // Near the top of its ephemeral range the system hands out ports above the base range.
        let (listener, port) = (0..100)
            .find_map(|_| {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
                let port = listener.local_addr().ok()?.port();
                Address::BASE_PORTS
                    .contains(&port)
                    .then_some((listener, port))
            })
            .context("no free loopback port in the base range")?;
        let silent = std::thread::spawn(move || listener.accept().map(|(socket, _)| socket));
        let address: Address = format!("127.0.0.1:{port}").parse()?;
        let started = std::time::Instant::now();
        let live = || started.elapsed() < Duration::from_millis(300);
        let result = http::get_routed(
            &address,
            None,
            "client",
            "/pair",
            &[],
            Duration::from_secs(30),
            &live,
        );
        assert!(result.is_err());
        let waited = started.elapsed();
        assert!(
            waited < Duration::from_secs(2),
            "cancelled after {waited:?} instead of within a poll"
        );
        drop(silent.join());
        Ok(())
    }

    #[test]
    fn session_endpoint_uses_authenticated_address_including_scope() -> Result<()> {
        let peer: SocketAddr = "[fe80::1%4]:47984".parse()?;
        let (url, remote) = session_endpoint("rtspenc://10.0.0.1:48110", peer)?;
        assert_eq!(url, "rtspenc://[fe80::1]:48110");
        assert_eq!(remote, "[fe80::1%4]:48110".parse()?);
        for raw in [
            "https://10.0.0.1:48110",
            "rtsp://10.0.0.1:0",
            "rtsp://user@10.0.0.1:48110",
        ] {
            assert!(session_endpoint(raw, peer).is_err(), "{raw}");
        }
        Ok(())
    }
}
