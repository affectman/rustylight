use std::{
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{SocketAddr, TcpStream},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned,
    client::{
        Resumption,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{self, CryptoProvider},
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
};
use url::form_urlencoded;

use crate::{Address, HostError, Identity};

const HEADER_LIMIT: usize = 16 * 1024;

/// The ring crypto provider for every TLS connection to a host. rustls 0.23.48 deprecates
/// it for lacking post-quantum key exchange; GameStream hosts do not negotiate that, and
/// ring keeps the Android, webOS and macOS cross builds free of aws-lc's CMake and NASM.
#[allow(deprecated)]
pub fn tls_provider() -> CryptoProvider {
    crypto::ring::default_provider()
}
pub(crate) const BODY_LIMIT: usize = 512 * 1024;

#[derive(Debug, thiserror::Error)]
#[error("Unexpected HTTP status {0}")]
pub(crate) struct HttpStatus(pub u16);

#[derive(Debug)]
struct PinnedCert(Vec<u8>);

impl ServerCertVerifier for PinnedCert {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if cert.as_ref() != self.0 {
            return Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls12_signature(
            message,
            cert,
            signature,
            &tls_provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls13_signature(
            message,
            cert,
            signature,
            &tls_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        tls_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub(crate) fn tls(identity: &Identity, pinned: Vec<u8>) -> Result<Arc<ClientConfig>> {
    crate::pairing::certificate(&pinned)?;
    let mut config = ClientConfig::builder_with_provider(Arc::new(tls_provider()))
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedCert(pinned)))
        .with_client_auth_cert(
            vec![identity.der()?],
            PrivatePkcs8KeyDer::from(identity.key.to_vec()).into(),
        )?;
    // Sunshine authenticates each HTTPS connection with the client certificate.
    config.resumption = Resumption::disabled();
    Ok(Arc::new(config))
}

/// Whether the caller still wants the answer. A request that can be cancelled checks it while
/// it waits, so closing a window or leaving the PIN page ends the request within a poll.
pub(crate) enum Live<'a> {
    Always,
    Borrowed(&'a dyn Fn() -> bool),
    Shared(Arc<dyn Fn() -> bool + Send + Sync>),
}

impl Live<'_> {
    fn check(&self) -> bool {
        match self {
            Self::Always => true,
            Self::Borrowed(live) => live(),
            Self::Shared(live) => live(),
        }
    }

    fn polled(&self) -> bool {
        !matches!(self, Self::Always)
    }
}

/// How often a cancellable request looks at its caller while the host is silent.
const LIVE_POLL: Duration = Duration::from_millis(250);

pub(crate) struct Connection<'a> {
    socket: TcpStream,
    deadline: Instant,
    live: Live<'a>,
    /// Longest silence of the peer: a stalled transfer fails, a slow launch does not.
    stall: Option<Duration>,
    /// A clipboard or file transfer: when it started and the bytes it has moved. Every
    /// byte moves the deadline (`transfer_deadline`).
    transfer: Option<(Instant, u64)>,
}
impl Connection<'_> {
    fn moved(&mut self, count: usize) {
        if let Some((start, bytes)) = &mut self.transfer {
            *bytes += count as u64;
            self.deadline = transfer_deadline(*start, *bytes);
        }
    }

    fn wait(&self, since: Instant) -> std::io::Result<Duration> {
        if !self.live.check() {
            return Err(ErrorKind::ConnectionAborted.into());
        }
        let until = match self.stall {
            Some(stall) => self.deadline.min(since + stall),
            None => self.deadline,
        };
        let remaining = until
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| std::io::Error::from(ErrorKind::TimedOut))?;
        Ok(if self.live.polled() {
            remaining.min(LIVE_POLL)
        } else {
            remaining
        })
    }
}
impl Read for Connection<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let since = Instant::now();
        loop {
            self.socket.set_read_timeout(Some(self.wait(since)?))?;
            match self.socket.read(buf) {
                // Only the poll interval ran out: look at the caller and the deadlines again.
                Err(error)
                    if self.live.polled()
                        && matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Ok(count) => {
                    self.moved(count);
                    return Ok(count);
                }
                result => return result,
            }
        }
    }
}
impl Write for Connection<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if !self.live.check() {
            return Err(ErrorKind::ConnectionAborted.into());
        }
        // A send that timed out leaves a Windows socket unusable, so writes are not polled.
        let until = match self.stall {
            Some(stall) => self.deadline.min(Instant::now() + stall),
            None => self.deadline,
        };
        let remaining = until
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| std::io::Error::from(ErrorKind::TimedOut))?;
        self.socket.set_write_timeout(Some(remaining))?;
        let count = self.socket.write(buf)?;
        self.moved(count);
        Ok(count)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.socket.flush()
    }
}

pub(crate) fn get(
    address: &Address,
    tls: Option<&Arc<ClientConfig>>,
    id: &str,
    route: &str,
    params: &[(&str, String)],
    timeout: Duration,
) -> Result<Vec<u8>> {
    request(address, tls, id, route, params, None, timeout, Live::Always).map(|(body, _)| body)
}

/// A paired request that carries a body: `content` is its type and bytes.
pub(crate) fn post(
    address: &Address,
    tls: &Arc<ClientConfig>,
    id: &str,
    route: &str,
    content: (&str, &[u8]),
    timeout: Duration,
) -> Result<Vec<u8>> {
    request(
        address,
        Some(tls),
        id,
        route,
        &[],
        Some(content),
        timeout,
        Live::Always,
    )
    .map(|(body, _)| body)
}

/// A request the caller can abandon: `live` is checked while connecting and while waiting for
/// the answer, so a long `/launch` or a pairing that waits for the PIN ends promptly.
pub(crate) fn get_routed(
    address: &Address,
    tls: Option<&Arc<ClientConfig>>,
    id: &str,
    route: &str,
    params: &[(&str, String)],
    timeout: Duration,
    live: &dyn Fn() -> bool,
) -> Result<(Vec<u8>, SocketAddr)> {
    request(
        address,
        tls,
        id,
        route,
        params,
        None,
        timeout,
        Live::Borrowed(live),
    )
}

#[allow(clippy::too_many_arguments)] // The request line, its body and how long to wait.
fn request(
    address: &Address,
    tls: Option<&Arc<ClientConfig>>,
    id: &str,
    route: &str,
    params: &[(&str, String)],
    content: Option<(&str, &[u8])>,
    timeout: Duration,
    live: Live<'_>,
) -> Result<(Vec<u8>, SocketAddr)> {
    ensure!(live.check(), "host request cancelled");
    let port = if tls.is_some() {
        address.port - 5
    } else {
        address.port
    };
    let now = Instant::now();
    let connect_deadline = now + timeout.min(Duration::from_secs(4));
    let endpoints = endpoints_within(address, port, connect_deadline, &live)
        .with_context(|| format!("Не удалось определить адрес компьютера {}", address.host))?;
    let connected = connect_any(&endpoints, connect_deadline, &live);
    ensure!(live.check(), "host request cancelled");
    let socket = connected
        .map_err(|error| match error {
            Some(error) => anyhow::Error::from(error),
            None => anyhow!("Host has no reachable address"),
        })
        .with_context(|| {
            format!("Компьютер {address} недоступен. Проверьте адрес, VPN и доступ к порту {port}")
        })?;
    let peer = socket.peer_addr()?;
    let socket = Connection {
        socket,
        deadline: now + timeout,
        live,
        stall: None,
        transfer: None,
    };
    let mut query = form_urlencoded::Serializer::new(String::new());
    query.append_pair("uniqueid", id);
    for (name, value) in params {
        query.append_pair(name, value);
    }
    let (method, body, fields) = match content {
        Some((kind, body)) => (
            "POST",
            body,
            format!("Content-Type: {kind}\r\nContent-Length: {}\r\n", body.len()),
        ),
        None => ("GET", &[][..], String::new()),
    };
    let request = format!(
        "{method} {route}?{} HTTP/1.1\r\nHost: {}:{port}\r\n{fields}Connection: close\r\n\r\n",
        query.finish(),
        address.authority(false)
    );
    let limit = if route == "/appasset" {
        4 * 1024 * 1024
    } else {
        BODY_LIMIT
    };
    ensure!(socket.live.check(), "host request cancelled");
    if let Some(config) = tls {
        map_tls_error(exchange(
            open_tls(address, config, socket)?,
            &request,
            body,
            limit,
        ))
        .map(|body| (body, peer))
    } else {
        exchange(socket, &request, body, limit).map(|body| (body, peer))
    }
}

/// The next address is tried this long after the previous one if it has not answered yet
/// (RFC 8305), so a dead IPv6 route or a stale address does not use up the whole deadline.
const CONNECT_STAGGER: Duration = Duration::from_millis(250);

/// Connect to whichever endpoint answers first. Attempts start in order, each one as soon as
/// the previous failed or after [`CONNECT_STAGGER`]. `None` means there was nothing to try.
fn connect_any(
    endpoints: &[SocketAddr],
    deadline: Instant,
    live: &Live<'_>,
) -> std::result::Result<TcpStream, Option<std::io::Error>> {
    let (tx, rx) = mpsc::channel();
    let mut started = 0;
    let mut pending = 0;
    let mut next_start = Instant::now();
    let mut last_error = None;
    loop {
        if !live.check() {
            return Err(Some(ErrorKind::ConnectionAborted.into()));
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        if started < endpoints.len() && now >= next_start {
            let endpoint = endpoints[started];
            let timeout = deadline - now;
            let sender = tx.clone();
            // A losing attempt finishes on its own and its socket is dropped.
            let spawned = std::thread::Builder::new()
                .name("host-connect".into())
                .spawn(move || {
                    let _ = sender.send(TcpStream::connect_timeout(&endpoint, timeout));
                });
            started += 1;
            match spawned {
                Ok(_) => pending += 1,
                Err(error) => last_error = Some(error),
            }
            next_start = now + CONNECT_STAGGER;
        }
        if pending == 0 && started == endpoints.len() {
            break;
        }
        let until = if started < endpoints.len() {
            next_start.min(deadline)
        } else {
            deadline
        };
        let wait = until
            .saturating_duration_since(Instant::now())
            .min(LIVE_POLL);
        match rx.recv_timeout(wait) {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(error)) => {
                pending -= 1;
                last_error = Some(error);
                // Refused or unreachable: try the next address right away.
                next_start = Instant::now();
            }
            Err(_) => {}
        }
    }
    Err(last_error.or_else(|| (!endpoints.is_empty()).then(|| ErrorKind::TimedOut.into())))
}

/// A transfer has this long plus one second for every `TRANSFER_MIN_RATE` bytes it has moved,
/// as on the host. A link the stream itself works on (about 1 Mbit/s and up) finishes the
/// largest file, however long that takes.
const TRANSFER_GRACE: Duration = Duration::from_secs(30);
const TRANSFER_MIN_RATE: f64 = (128 * 1024) as f64;

/// When a transfer that started at `start` and has moved `bytes` runs out of time.
fn transfer_deadline(start: Instant, bytes: u64) -> Instant {
    start + TRANSFER_GRACE + Duration::from_secs_f64(bytes as f64 / TRANSFER_MIN_RATE)
}

/// How long a connection to the host may take.
#[derive(Clone, Copy)]
pub(crate) enum Budget {
    /// A short exchange: this long in all.
    Fixed(Duration),
    /// Clipboard or file data: the time grows with the bytes moved.
    Transfer,
}

/// A connection for clipboard and file transfers: cancelled with the stream, and failed when the
/// host sends nothing for 8 s.
pub(crate) fn connect_peer(
    peer: SocketAddr,
    budget: Budget,
    live: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<Connection<'static>> {
    let start = Instant::now();
    let (deadline, transfer) = match budget {
        Budget::Fixed(timeout) => (start + timeout, None),
        Budget::Transfer => (transfer_deadline(start, 0), Some((start, 0))),
    };
    let connect = deadline.saturating_duration_since(start);
    let socket = TcpStream::connect_timeout(&peer, connect.min(Duration::from_secs(4)))?;
    Ok(Connection {
        socket,
        deadline,
        live: Live::Shared(live),
        stall: Some(Duration::from_secs(8)),
        transfer,
    })
}

pub(crate) fn open_tls<'a>(
    address: &Address,
    config: &Arc<ClientConfig>,
    socket: Connection<'a>,
) -> Result<StreamOwned<ClientConnection, Connection<'a>>> {
    let name = ServerName::try_from(address.host.clone()).context("Invalid host name")?;
    let connection = ClientConnection::new(config.clone(), name)?;
    Ok(StreamOwned::new(connection, socket))
}

pub(crate) fn map_tls_error<T>(result: Result<T>) -> Result<T> {
    if let Err(err) = &result
        && let Some(io) = err.downcast_ref::<std::io::Error>()
        && let Some(rustls::Error::InvalidCertificate(
            rustls::CertificateError::ApplicationVerificationFailure,
        )) = io.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>())
    {
        return Err(HostError::CertificateChanged.into());
    }
    result
}

pub(crate) fn read_header(input: &mut impl BufRead) -> Result<Vec<u8>> {
    let mut header = Vec::with_capacity(512);
    loop {
        let available = HEADER_LIMIT.saturating_sub(header.len());
        ensure!(available > 0, "HTTP headers are too large");
        let count = (&mut *input)
            .take(available as u64)
            .read_until(b'\n', &mut header)?;
        ensure!(count > 0, "Incomplete HTTP response");
        if header.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    Ok(header)
}

fn exchange(
    mut io: impl Read + Write,
    request: &str,
    body: &[u8],
    limit: usize,
) -> Result<Vec<u8>> {
    io.write_all(request.as_bytes())?;
    io.write_all(body)?;
    io.flush()?;
    let mut input = BufReader::new(io);
    let header = read_header(&mut input)?;
    let mut slots = [httparse::EMPTY_HEADER; 64];
    let mut reply = httparse::Response::new(&mut slots);
    ensure!(
        reply.parse(&header)?.is_complete(),
        "Incomplete HTTP response"
    );
    if reply.code != Some(200) {
        return Err(HttpStatus(reply.code.unwrap_or(0)).into());
    }
    let mut length = None;
    for field in reply.headers {
        if field.name.eq_ignore_ascii_case("Content-Length") {
            ensure!(length.is_none(), "Ambiguous HTTP response length");
            length = Some(std::str::from_utf8(field.value)?.trim().parse::<usize>()?);
        }
        if field.name.eq_ignore_ascii_case("Transfer-Encoding") {
            bail!("Unsupported response encoding");
        }
    }
    let mut bytes = Vec::new();
    if let Some(length) = length {
        ensure!(length <= limit, "Host response too large");
        bytes.resize(length, 0);
        input.read_exact(&mut bytes)?;
    } else {
        match input.take((limit + 1) as u64).read_to_end(&mut bytes) {
            Ok(_) => {}
            // Some GameStream hosts close TLS as soon as they have sent the final bytes.
            Err(err) if err.kind() == ErrorKind::UnexpectedEof && !bytes.is_empty() => {}
            Err(err) => return Err(err.into()),
        }
        ensure!(bytes.len() <= limit, "Host response too large");
    }
    Ok(bytes)
}

/// The address's endpoints, resolved by the time `deadline` comes and given up when the request
/// is cancelled. A system lookup blocks with no timeout of its own: a VPN's DNS server that went
/// away holds it for tens of seconds, and the launcher would wait that long on a status or a
/// start. Literal addresses need no lookup.
fn endpoints_within(
    address: &Address,
    port: u16,
    deadline: Instant,
    live: &Live<'_>,
) -> Result<Vec<SocketAddr>> {
    if address.host.parse::<std::net::IpAddr>().is_ok() {
        return Ok(address.endpoints(port)?);
    }
    let target = address.clone();
    let (sender, results) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("resolve-host".into())
        .spawn(move || {
            let _ = sender.send(target.endpoints(port));
        })?;
    loop {
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(250));
        match results.recv_timeout(wait) {
            Ok(found) => return Ok(found?),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                if Instant::now() < deadline && live.check() => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                ensure!(live.check(), "host request cancelled");
                anyhow::bail!("name lookup timed out")
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                anyhow::bail!("name lookup failed")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_transfer_deadline_grows_with_the_bytes_moved() {
        let start = Instant::now();
        // The largest file over a 1.5 Mbit/s link: the deadline stays ahead all the way.
        let link = 1_500_000 / 8;
        for bytes in (0..=crate::clipboard::FILE_LIMIT).step_by(1 << 20) {
            let now = start + Duration::from_secs_f64(bytes as f64 / f64::from(link));
            assert!(now < transfer_deadline(start, bytes), "{bytes} bytes");
        }
        // A host that trickles 64 KiB a second runs out of time after a minute.
        let trickle = 64 * 1024;
        let expires = (0..)
            .find(|&second: &u64| {
                start + Duration::from_secs(second) >= transfer_deadline(start, second * trickle)
            })
            .unwrap();
        assert_eq!(expires, 60);
    }

    #[test]
    fn a_silent_first_address_does_not_hold_up_the_next() -> std::io::Result<()> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        // TEST-NET-1 never answers: the attempt hangs or fails, either way the loopback wins.
        let endpoints = ["192.0.2.1:9".parse().unwrap(), listener.local_addr()?];
        let started = Instant::now();
        let connected = connect_any(&endpoints, started + Duration::from_secs(4), &Live::Always);
        assert!(connected.is_ok());
        assert!(started.elapsed() < Duration::from_secs(2));
        Ok(())
    }

    #[test]
    fn no_endpoints_is_reported_as_nothing_to_try() {
        let connected = connect_any(&[], Instant::now() + Duration::from_secs(1), &Live::Always);
        assert!(matches!(connected, Err(None)));
    }
}
