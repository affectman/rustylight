use crate::{AudioLayout, Config, StreamOptions, VideoCodec};
use anyhow::{Context, Result, anyhow, ensure};
use ring::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, Tag, UnboundKey};
use std::{
    collections::HashMap,
    io::{self, BufRead, BufReader, Read, Write},
    net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs},
    sync::mpsc,
    time::{Duration, Instant},
};
use url::Url;

const LIMIT: usize = 64 * 1024;
const HANDSHAKE_BUDGET: Duration = Duration::from_secs(10);

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "RTSP negotiation deadline reached"))
}

struct Connection {
    socket: TcpStream,
    deadline: Instant,
}

impl Read for Connection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            self.socket
                .set_read_timeout(Some(remaining(self.deadline)?))?;
            match self.socket.read(buf) {
                // With a 1 ms system timer, Windows ends a socket wait up to a fraction of a
                // millisecond before `Instant` reaches the deadline. Wait out the rest, so a step
                // fails only once the shared budget is spent and the next one gets none of it.
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                result => return result,
            }
        }
    }
}
impl Write for Connection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.socket
            .set_write_timeout(Some(remaining(self.deadline)?))?;
        self.socket.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

fn resolve(host: &str, port: u16, deadline: Instant) -> Result<SocketAddr> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let host = host.to_owned();
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("resolve-rtsp".into())
        .spawn(move || {
            let _ = tx.send(
                (host.as_str(), port)
                    .to_socket_addrs()
                    .map(|mut ips| ips.next()),
            );
        })?;
    rx.recv_timeout(remaining(deadline)?)
        .context("RTSP resolution timed out")??
        .context("RTSP address has no endpoints")
}

pub(crate) fn cipher(key: &[u8; 16]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_128_GCM, key).expect("16-byte AES key"))
}

pub(crate) fn nonce(sequence: u32, domain: &[u8; 2]) -> Nonce {
    let mut bytes = [0; 12];
    bytes[..4].copy_from_slice(&sequence.to_le_bytes());
    bytes[10..].copy_from_slice(domain);
    Nonce::assume_unique_for_key(bytes)
}

fn envelope(key: &LessSafeKey, sequence: u32, mut message: Vec<u8>) -> Result<Vec<u8>> {
    let tag = key
        .seal_in_place_separate_tag(nonce(sequence, b"CR"), Aad::empty(), &mut message)
        .map_err(|_| anyhow!("RTSP encryption failed"))?;
    let mut out = Vec::with_capacity(24 + message.len());
    out.extend((u32::try_from(message.len())? | 0x8000_0000).to_be_bytes());
    out.extend(sequence.to_be_bytes());
    out.extend(tag.as_ref());
    out.extend(message);
    Ok(out)
}

fn open(key: &LessSafeKey, sequence: u32, reader: &mut impl Read) -> Result<Vec<u8>> {
    let mut header = [0; 24];
    reader.read_exact(&mut header)?;
    let word = u32::from_be_bytes(header[..4].try_into()?);
    let len = (word & 0x7fff_ffff) as usize;
    ensure!(
        word & 0x8000_0000 != 0 && (1..=LIMIT).contains(&len),
        "invalid RTSP envelope"
    );
    ensure!(
        header[4..8] == sequence.to_be_bytes(),
        "RTSP sequence mismatch"
    );
    let mut bytes = vec![0; len];
    reader.read_exact(&mut bytes)?;
    key.open_in_place_separate_tag(
        nonce(sequence, b"HR"),
        Aad::empty(),
        Tag::from(<[u8; 16]>::try_from(&header[8..])?),
        &mut bytes,
        0..,
    )
    .map_err(|_| anyhow!("RTSP reply authentication failed"))?;
    Ok(bytes)
}

struct Reply {
    headers: HashMap<String, String>,
    body: String,
}

fn reply(reader: impl Read, sequence: u32, describe: bool) -> Result<Reply> {
    let mut input = BufReader::new(reader.take((LIMIT + 1) as u64));
    let mut line = String::new();
    input.read_line(&mut line)?;
    let mut status = line.split_ascii_whitespace();
    ensure!(status.next() == Some("RTSP/1.0"), "invalid RTSP response");
    let code = status
        .next()
        .context("missing RTSP status")?
        .parse::<u16>()?;
    ensure!(code == 200, "RTSP host returned status {code}");
    let mut headers = HashMap::new();
    let mut length = line.len();
    loop {
        line.clear();
        let read = input.read_line(&mut line)?;
        length += read;
        ensure!(
            read > 0 && length <= LIMIT && headers.len() < 128,
            "invalid RTSP headers"
        );
        if line == "\r\n" {
            break;
        }
        let (k, v) = line
            .trim_end()
            .split_once(':')
            .context("malformed RTSP header")?;
        ensure!(
            headers
                .insert(k.to_ascii_lowercase(), v.trim().to_string())
                .is_none(),
            "duplicate RTSP header"
        );
    }
    ensure!(
        headers.get("cseq").and_then(|s| s.parse::<u32>().ok()) == Some(sequence),
        "invalid RTSP CSeq"
    );
    let count = headers
        .get("content-length")
        .map(|s| s.parse::<usize>())
        .transpose()?;
    let mut bytes = Vec::new();
    if let Some(count) = count {
        ensure!(count <= LIMIT - length, "RTSP body exceeds limit");
        bytes.resize(count, 0);
        input.read_exact(&mut bytes)?;
    } else if describe {
        // Sunshine sends SDP after the DESCRIBE headers without a Content-Length.
        input.read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= LIMIT - length, "RTSP body exceeds limit");
    }
    Ok(Reply {
        headers,
        body: String::from_utf8(bytes)?,
    })
}

struct Handshake<'a> {
    remote: SocketAddr,
    secure: Option<LessSafeKey>,
    session: Option<String>,
    sequence: u32,
    deadline: Instant,
    live: &'a dyn Fn() -> bool,
}

impl Handshake<'_> {
    fn call(&mut self, method: &str, target: &str, extra: &str, body: &str) -> Result<Reply> {
        ensure!((self.live)(), "RTSP negotiation cancelled");
        self.sequence += 1;
        let seq = self.sequence;
        let session = self
            .session
            .as_ref()
            .map(|s| format!("Session: {s}\r\n"))
            .unwrap_or_default();
        let request = format!(
            "{method} {target} RTSP/1.0\r\nCSeq: {seq}\r\nX-GS-ClientVersion: 14\r\n{session}{extra}Content-length: {}\r\n\r\n{body}",
            body.len()
        );
        let response = (|| {
            let mut socket = Connection {
                socket: TcpStream::connect_timeout(&self.remote, remaining(self.deadline)?)?,
                deadline: self.deadline,
            };
            ensure!((self.live)(), "RTSP negotiation cancelled");
            if let Some(key) = &self.secure {
                socket.write_all(&envelope(key, seq, request.into_bytes())?)?;
                reply(
                    open(key, seq, &mut socket)?.as_slice(),
                    seq,
                    method == "DESCRIBE",
                )
            } else {
                socket.write_all(request.as_bytes())?;
                reply(socket, seq, method == "DESCRIBE")
            }
        })();
        response.with_context(|| format!("RTSP {method} failed"))
    }

    fn setup(&mut self, kind: &str) -> Result<(SocketAddr, String)> {
        let reply = self.call(
            "SETUP",
            &format!("streamid={kind}/0/0"),
            "Transport: unicast;X-GS-ClientPort=50000-50001\r\n",
            "",
        )?;
        let token = reply
            .headers
            .get("session")
            .and_then(|v| v.split(';').next())
            .context("missing RTSP session")?;
        ensure!(
            !token.is_empty() && token.len() <= 256 && token.bytes().all(|b| b.is_ascii_graphic()),
            "invalid RTSP session"
        );
        if let Some(existing) = self.session.as_ref() {
            ensure!(existing == token, "RTSP session changed");
        } else {
            self.session = Some(token.to_string());
        }
        let port = reply
            .headers
            .get("transport")
            .and_then(|v| {
                v.split(';')
                    .find_map(|part| part.trim().strip_prefix("server_port="))
            })
            .and_then(|v| v.split('-').next())
            .context("missing UDP port")?
            .parse::<u16>()?;
        ensure!(port != 0, "invalid UDP port");
        let binding = if kind == "control" {
            "x-ss-connect-data"
        } else {
            "x-ss-ping-payload"
        };
        let mut address = self.remote;
        address.set_port(port);
        Ok((
            address,
            reply
                .headers
                .get(binding)
                .context("missing session binding")?
                .clone(),
        ))
    }
}

pub(crate) struct Endpoints {
    pub audio: (SocketAddr, [u8; 16]),
    pub video: (SocketAddr, [u8; 16]),
    pub control: (SocketAddr, u32),
    pub encrypted_audio: bool,
    pub encrypted_video: bool,
    pub host_features: u32,
    pub audio_layout: AudioLayout,
    /// Lost frames are recovered by reference invalidation: the host offers it
    /// (`refPicInvalidation`) and the client asked for it.
    pub reference_invalidation: bool,
}

/// Where the host is, for the parts of the stream setup that depend on the path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// The local network: private and link-local addresses, and this machine.
    Local,
    /// Everything else: the internet, carrier-grade NAT and overlay VPNs such as Tailscale.
    Remote { ipv6: bool },
}

impl Route {
    /// Like moonlight-common-c's local-address check (RFC 1918, link-local, unique-local IPv6 and
    /// the old site-local range, NAT64 excluded); loopback also counts as local here.
    pub(crate) fn of(address: IpAddr) -> Self {
        match address.to_canonical() {
            IpAddr::V4(ip) => {
                if ip.is_private() || ip.is_link_local() || ip.is_loopback() {
                    Self::Local
                } else {
                    Self::Remote { ipv6: false }
                }
            }
            IpAddr::V6(ip) => {
                let segment = ip.segments()[0];
                let nat64 = ip.segments()[..6] == [0x64, 0xff9b, 0, 0, 0, 0];
                let local = ip.is_loopback()
                    || ip.is_unicast_link_local()
                    || segment & 0xffc0 == 0xfec0
                    || ip.is_unique_local();
                // Tailscale's IPv6 range is unique-local but is the same tunnel (MTU 1280) as
                // its 100.64/10 addresses, which are remote.
                if local && !nat64 && !crate::is_tailscale(IpAddr::V6(ip)) {
                    Self::Local
                } else {
                    Self::Remote { ipv6: true }
                }
            }
        }
    }

    /// The video payload per packet. Remote paths may run through tunnels with an MTU near 1280,
    /// so the encrypted packet still fits there without IP fragmentation.
    fn packet_size(self, encrypted_video: bool) -> u32 {
        let size = match self {
            Self::Local => 1200,
            Self::Remote { ipv6: false } => 1024,
            Self::Remote { ipv6: true } => 1184,
        };
        if encrypted_video && self != Self::Local {
            size - 32
        } else {
            size
        }
    }

    /// DSCP classes the host tags its packets with: interactive video and voice on the local
    /// network, none on paths where routers may drop or remark tagged traffic.
    fn qos(self) -> (u32, u32) {
        match self {
            Self::Local => (5, 4),
            Self::Remote { .. } => (0, 0),
        }
    }
}

fn audio_layout(sdp: &str, channels: u8) -> Result<AudioLayout> {
    if channels == 2 {
        return Ok(AudioLayout {
            streams: 1,
            coupled_streams: 1,
            mapping: vec![0, 1],
        });
    }
    let expected = if channels == 6 {
        "642012345"
    } else {
        "85301234567"
    };
    ensure!(
        sdp.lines().any(
            |line| line.strip_prefix("a=fmtp:97 surround-params:") == Some(expected)
                || line.strip_prefix("a=fmtp:97 surround-params=") == Some(expected)
        ),
        "Host did not confirm the requested surround layout"
    );
    Ok(AudioLayout {
        streams: if channels == 6 { 4 } else { 5 },
        coupled_streams: if channels == 6 { 2 } else { 3 },
        mapping: (0..channels).collect(),
    })
}

fn announce(
    config: &Config,
    options: StreamOptions,
    encryption: u32,
    route: Route,
    reference_invalidation: bool,
) -> String {
    let codec = match options.video_codec(config.hevc) {
        VideoCodec::H264 => 0,
        VideoCodec::Hevc => 1,
        VideoCodec::Av1 => 2,
    };
    let mask = match options.audio_channels {
        6 => 0x3f,
        8 => 0x63f,
        _ => 3,
    };
    let csc = if options.hdr { 4 } else { 2 } | u8::from(options.full_range);
    let attrs = [
        ("x-nv-video[0].clientViewportWd", config.width),
        ("x-nv-video[0].clientViewportHt", config.height),
        ("x-nv-video[0].maxFPS", config.fps),
        ("x-nv-vqos[0].bw.maximumBitrateKbps", config.bitrate_kbps),
        ("x-ml-video.configuredBitrateKbps", config.bitrate_kbps),
        ("x-nv-vqos[0].bitStreamFormat", codec),
        (
            "x-nv-video[0].packetSize",
            route.packet_size(encryption & 2 != 0),
        ),
        ("x-nv-video[0].videoEncoderSlicesPerFrame", 1),
        // Any number of references (0) lets the host invalidate lost ones; one forces keyframes.
        (
            "x-nv-video[0].maxNumReferenceFrames",
            u32::from(!reference_invalidation),
        ),
        // Small frames get at least two parity packets, as moonlight-common-c asks Sunshine for.
        ("x-nv-vqos[0].fec.minRequiredFecPackets", 2),
        ("x-nv-vqos[0].qosTrafficType", route.qos().0),
        ("x-nv-aqos.qosTrafficType", route.qos().1),
        ("x-nv-video[0].encoderCscMode", u32::from(csc)),
        ("x-nv-video[0].dynamicRangeMode", u32::from(options.hdr)),
        (
            "x-ss-video[0].chromaSamplingType",
            u32::from(options.chroma_444),
        ),
        ("x-nv-aqos.packetDuration", 5),
        (
            "x-nv-audio.surround.numChannels",
            u32::from(options.audio_channels),
        ),
        ("x-nv-audio.surround.channelMask", mask),
        ("x-nv-audio.surround.AudioQuality", 0),
        // Sunshine wraps host feedback in AES-GCM only for control protocol 13.
        ("x-nv-general.useReliableUdp", 13),
        ("x-ss-general.encryptionEnabled", encryption),
        ("x-ml-general.featureFlags", 2),
    ];
    use std::fmt::Write as _;
    let mut sdp = String::from("v=0\r\ns=Rustylight\r\nt=0 0\r\n");
    for (attribute, value) in attrs {
        write!(sdp, "a={attribute}:{value}\r\n").expect("write to String");
    }
    // Only Rustyshine offers extensions, so Sunshine never sees this attribute.
    if options.extensions != 0 {
        write!(
            sdp,
            "a=x-rs-general.extensions:{}\r\n",
            options.extensions & crate::extensions::KNOWN
        )
        .expect("write to String");
    }
    sdp
}

pub(crate) fn negotiate(
    config: &Config,
    options: StreamOptions,
    remote: Option<SocketAddr>,
    deadline: Option<Instant>,
    live: &dyn Fn() -> bool,
) -> Result<Endpoints> {
    let limit = Instant::now() + HANDSHAKE_BUDGET;
    let deadline = deadline.map_or(limit, |deadline| deadline.min(limit));
    let url = Url::parse(&config.url)?;
    let secure = match url.scheme() {
        "rtsp" => false,
        "rtspenc" => true,
        other => anyhow::bail!("unsupported RTSP scheme {other}"),
    };
    ensure!(
        !options.require_full_encryption || secure,
        "Host did not offer encrypted RTSP"
    );
    ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "invalid RTSP endpoint"
    );
    let host = url
        .host_str()
        .context("missing RTSP host")?
        .trim_matches(['[', ']']);
    let remote = match remote {
        Some(remote) => remote,
        None => resolve(host, url.port().context("missing RTSP port")?, deadline)?,
    };
    let mut client = Handshake {
        remote,
        secure: secure.then(|| cipher(&config.key)),
        session: None,
        sequence: 0,
        deadline,
        live,
    };
    client.call("OPTIONS", "*", "", "")?;
    let sdp = client
        .call("DESCRIBE", &config.url, "Accept: application/sdp\r\n", "")?
        .body;
    let flag = |name: &str, fallback: u32| -> Result<u32> {
        Ok(sdp
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .map(|s| s.trim().parse::<u32>())
            .transpose()?
            .unwrap_or(fallback))
    };
    let supported = flag("a=x-ss-general.encryptionSupported:", 0)?;
    let requested = flag("a=x-ss-general.encryptionRequested:", 0)?;
    let enabled = supported & 7;
    ensure!(
        enabled & 1 == 1
            && requested & !enabled == 0
            && (!options.require_full_encryption || enabled == 7),
        "required stream encryption unavailable (host supports {supported:#x}, requests {requested:#x})"
    );
    match options.video_codec(config.hevc) {
        VideoCodec::Hevc => ensure!(
            sdp.contains("sprop-parameter-sets=AAAAAU"),
            "Host does not offer HEVC"
        ),
        VideoCodec::Av1 => ensure!(
            sdp.lines().any(|line| line == "a=rtpmap:98 AV1/90000"),
            "Host does not offer AV1"
        ),
        VideoCodec::H264 => {}
    }
    let audio_layout = audio_layout(&sdp, options.audio_channels)?;
    let host_features = flag("a=x-ss-general.featureFlags:", 0)?;
    let reference_invalidation = options.takes_many_references(config.hevc)
        && flag("a=x-nv-video[0].refPicInvalidation:", 0)? == 1;
    let (a, a_binding) = client.setup("audio")?;
    let (v, v_binding) = client.setup("video")?;
    let (c, c_binding) = client.setup("control")?;
    let endpoints = Endpoints {
        audio: (
            a,
            a_binding
                .as_bytes()
                .try_into()
                .context("invalid audio session binding")?,
        ),
        video: (
            v,
            v_binding
                .as_bytes()
                .try_into()
                .context("invalid video session binding")?,
        ),
        control: (c, c_binding.parse()?),
        encrypted_audio: enabled & 4 != 0,
        encrypted_video: enabled & 2 != 0,
        audio_layout,
        host_features,
        reference_invalidation,
    };
    let sdp = announce(
        config,
        options,
        enabled,
        Route::of(remote.ip()),
        reference_invalidation,
    );
    client.call(
        "ANNOUNCE",
        "streamid=control/13/0",
        "Content-Type: application/sdp\r\nHost: 0.0.0.0\r\n",
        &sdp,
    )?;
    client.call("PLAY", "/", "", "")?;
    Ok(endpoints)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sunshine_announce_includes_required_audio_and_video_fields() {
        let config = Config {
            url: "rtsp://127.0.0.1:48010".into(),
            key: [0; 16],
            key_id: 0,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 18_000,
            hevc: false,
        };
        let sdp = announce(&config, StreamOptions::default(), 5, Route::Local, false);
        for attr in [
            "a=x-nv-audio.surround.channelMask:3",
            "a=x-nv-audio.surround.AudioQuality:0",
            "a=x-nv-vqos[0].bw.maximumBitrateKbps:18000",
            "a=x-nv-video[0].videoEncoderSlicesPerFrame:1",
            "a=x-nv-video[0].maxNumReferenceFrames:1",
            "a=x-nv-general.useReliableUdp:13",
            "a=x-nv-vqos[0].fec.minRequiredFecPackets:2",
            "a=x-nv-vqos[0].qosTrafficType:5",
            "a=x-nv-aqos.qosTrafficType:4",
            "a=x-nv-video[0].packetSize:1200",
        ] {
            assert!(sdp.lines().any(|line| line == attr), "{attr}");
        }
        // Over a tunnel the encrypted video packet shrinks and nothing is tagged.
        let remote = announce(
            &config,
            StreamOptions::default(),
            7,
            Route::Remote { ipv6: false },
            true,
        );
        for attr in [
            "a=x-nv-video[0].maxNumReferenceFrames:0",
            "a=x-nv-video[0].packetSize:992",
            "a=x-nv-vqos[0].qosTrafficType:0",
            "a=x-nv-aqos.qosTrafficType:0",
        ] {
            assert!(remote.lines().any(|line| line == attr), "{attr}");
        }
    }

    #[test]
    fn h264_takes_many_references_only_where_its_decoder_was_checked() {
        let on = StreamOptions {
            reference_invalidation: true,
            ..StreamOptions::default()
        };
        assert!(on.takes_many_references(true));
        assert_eq!(on.takes_many_references(false), cfg!(windows), "H.264");
        assert!(!StreamOptions::default().takes_many_references(true));
    }

    #[test]
    fn routes_follow_moonlights_local_address_rule() {
        for local in [
            "192.168.1.2",
            "10.0.0.7",
            "172.20.1.1",
            "169.254.3.4",
            "127.0.0.1",
            "fe80::1",
            "fd00::5",
            "fec0::1",
            "::ffff:192.168.0.9",
            "::1",
        ] {
            assert_eq!(Route::of(local.parse().unwrap()), Route::Local, "{local}");
        }
        for (remote, ipv6) in [
            ("100.80.1.2", false),
            ("8.8.8.8", false),
            ("2001:db8::1", true),
            ("64:ff9b::c000:201", true),
            ("fd7a:115c:a1e0::1", true),
        ] {
            assert_eq!(
                Route::of(remote.parse().unwrap()),
                Route::Remote { ipv6 },
                "{remote}"
            );
        }
        assert_eq!(Route::Remote { ipv6: true }.packet_size(true), 1152);
        assert_eq!(Route::Local.packet_size(true), 1200);
    }

    #[test]
    fn sunshine_surround_must_echo_the_selected_channel_map() -> Result<()> {
        let layout = audio_layout("a=fmtp:97 surround-params=85301234567\n", 8)?;
        assert_eq!((layout.streams, layout.coupled_streams), (5, 3));
        assert_eq!(layout.mapping, (0..8).collect::<Vec<u8>>());
        assert!(audio_layout("a=fmtp:97 surround-params=85301234576\n", 8).is_err());
        assert!(audio_layout("a=fmtp:97 surround-params=642012345\n", 8).is_err());
        assert!(audio_layout("", 6).is_err());
        Ok(())
    }

    #[test]
    fn unfinished_replies_exhaust_the_shared_handshake_deadline() -> Result<()> {
        use std::net::TcpListener;
        for secure in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let remote = listener.local_addr()?;
            let (done, release) = mpsc::channel::<()>();
            std::thread::scope(|scope| -> Result<()> {
                let worker = scope.spawn(move || -> io::Result<()> {
                    let (mut peer, _) = listener.accept()?;
                    if secure {
                        peer.write_all(&[0x80, 0, 0, 0x10, 0, 0, 0, 1])?;
                    } else {
                        peer.write_all(
                            b"RTSP/1.0 200 OK\r\nCSeq: 1\r\nContent-Length: 2\r\n\r\na",
                        )?;
                    }
                    let _ = release.recv_timeout(Duration::from_secs(2));
                    Ok(())
                });
                let mut client = Handshake {
                    remote,
                    secure: secure.then(|| cipher(&[0; 16])),
                    session: None,
                    sequence: 0,
                    deadline: Instant::now() + Duration::from_millis(150),
                    live: &|| true,
                };
                assert!(client.call("OPTIONS", "*", "", "").is_err());
                // A later step inherits the same exhausted budget.
                assert!(remaining(client.deadline).is_err());
                assert!(client.call("DESCRIBE", "/", "", "").is_err());
                drop(done);
                worker.join().unwrap()?;
                Ok(())
            })?;
        }
        Ok(())
    }

    #[test]
    fn cancellation_between_rtsp_requests_prevents_play() -> Result<()> {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let mut client = Handshake {
            remote: listener.local_addr()?,
            secure: None,
            session: None,
            sequence: 1,
            deadline: Instant::now() + Duration::from_secs(1),
            live: &|| false,
        };
        assert!(client.call("PLAY", "/", "", "").is_err());
        assert_eq!(client.sequence, 1);
        assert!(matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        Ok(())
    }

    #[test]
    fn encrypted_rtsp_matches_host_fixture() -> Result<()> {
        let key = cipher(&std::array::from_fn(|i| i as u8));
        let encoded = envelope(&key, 1, b"OPTIONS * RTSP/1.0\r\nCSeq: 1\r\n\r\n".to_vec())?;
        let hex = encoded
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        assert_eq!(
            hex,
            "8000001f00000001d06be718b3794e03ca783f2d7693c55c9fe452003a42126671bd82a9c5dbf662a0b4e6d63cc95d20911c8c0cabb2bf"
        );
        Ok(())
    }

    #[test]
    fn rtsp_checks_response_sequence_and_body_size() {
        assert!(reply(b"RTSP/1.0 200 OK\r\nCSeq: 2\r\n\r\n".as_slice(), 1, false).is_err());
        assert!(
            reply(
                b"RTSP/1.0 200 OK\r\nCSeq: 1\r\nContent-Length: 99999999\r\n\r\n".as_slice(),
                1,
                false,
            )
            .is_err()
        );
    }

    /// Damaged replies and SDP never panic the RTSP reader or the audio layout parser.
    #[test]
    fn rtsp_replies_and_sdp_survive_damage() {
        use crate::noise::Noise;
        let mut noise = Noise::new(0x5eed_0004);
        let valid = "RTSP/1.0 200 OK\r\nCSeq: 2\r\nContent-Length: 72\r\nSession: DEADBEEF;timeout = 90\r\n\r\n\
                     a=fmtp:97 surround-params=21101\na=x-ss-general.featureFlags:3\n";
        let sdp = "a=fmtp:97 surround-params=642012345\na=fmtp:97 surround-params=21101\n\
                   a=rtpmap:97 opus/48000/2\n";
        for _ in 0..10_000 {
            let damaged = noise.mutate(valid.as_bytes());
            let _ = reply(damaged.as_slice(), 2, noise.below(2) == 0);
            let text = String::from_utf8_lossy(&noise.mutate(sdp.as_bytes())).into_owned();
            let _ = audio_layout(&text, [2, 6, 8][noise.below(3)]);
        }
    }

    #[test]
    fn sunshine_describe_uses_bounded_close_delimited_sdp() -> Result<()> {
        let header = "RTSP/1.0 200 OK\r\nCSeq: 2\r\nContent-type: application/sdp\r\n\r\n";
        let sdp = "a=x-ss-general.encryptionSupported:5\na=x-ss-general.encryptionRequested:1\n";
        let response = format!("{header}{sdp}");
        assert_eq!(reply(response.as_bytes(), 2, true)?.body, sdp);
        assert!(reply(response.as_bytes(), 2, false)?.body.is_empty());
        let oversized = format!("{header}{}", " ".repeat(LIMIT));
        assert!(reply(oversized.as_bytes(), 2, true).is_err());
        Ok(())
    }
}
