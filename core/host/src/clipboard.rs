use std::{
    io::{BufRead, BufReader, Read, Write},
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use rustls::ClientConfig;
use serde::{Deserialize, Serialize};

use crate::{Address, Host, HostError, http};

const OFFERS: &str = "/rustylight/clipboard/v1/offers";
const DATA: &str = "/rustylight/clipboard/v1/data";
const JSON_LIMIT: u64 = 32 * 1024;
const CONTROL_TIMEOUT: Duration = Duration::from_secs(8);
const DATA_TIMEOUT: Duration = Duration::from_secs(300);
const CHUNK: usize = 64 * 1024;
const RATE: f64 = (2 * 1024 * 1024) as f64;
pub const PNG_LIMIT: u64 = 32 * 1024 * 1024;
pub const FILE_LIMIT: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClipboardKind {
    Png,
    File,
}

impl ClipboardKind {
    fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::File => "application/octet-stream",
        }
    }

    pub fn limit(self) -> u64 {
        match self {
            Self::Png => PNG_LIMIT,
            Self::File => FILE_LIMIT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClipboardDirection {
    Upload,
    Download,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClipboardStatus {
    Pending,
    Approved,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ClipboardOffer {
    pub id: String,
    pub kind: ClipboardKind,
    /// Untrusted display text. Never use this as a path.
    pub name: String,
    pub size: u64,
    pub direction: ClipboardDirection,
    pub status: ClipboardStatus,
}

#[derive(Clone)]
pub struct ClipboardChannel {
    address: Address,
    tls: Arc<ClientConfig>,
    peer: SocketAddr,
    live: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Host {
    #[doc(hidden)]
    pub fn clipboard_channel(
        &self,
        mut peer: SocketAddr,
        live: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<ClipboardChannel> {
        peer.set_port(self.address.port - 5);
        Ok(ClipboardChannel {
            address: self.address.clone(),
            tls: self.tls.clone().ok_or(HostError::Unpaired)?,
            peer,
            live: Arc::new(live),
        })
    }
}

#[derive(Serialize)]
struct OfferRequest<'a> {
    kind: ClipboardKind,
    name: &'a str,
    size: u64,
}

#[derive(Deserialize)]
struct OfferReply {
    id: String,
}

fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

fn validate_offer(kind: ClipboardKind, name: &str, size: u64) -> Result<()> {
    ensure!(
        size <= kind.limit() && (kind == ClipboardKind::File || size >= 33),
        "Размер вложения вне допустимого диапазона"
    );
    ensure!(
        !name.trim().is_empty()
            && name.chars().count() <= 160
            && !name.chars().any(|c| c.is_control() || matches!(c,
                '/' | '\\' | '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )),
        "Недопустимое имя вложения"
    );
    Ok(())
}

fn validate_limit(offer: &ClipboardOffer) -> Result<()> {
    ensure!(valid_id(&offer.id), "Некорректный идентификатор вложения");
    validate_offer(offer.kind, &offer.name, offer.size)
}

fn parse_offers(body: &[u8]) -> Result<Vec<ClipboardOffer>> {
    let list: Vec<serde_json::Value> = serde_json::from_slice(body)?;
    ensure!(list.len() <= 16, "Too many clipboard offers");
    let mut offers = Vec::<ClipboardOffer>::new();
    let mut duplicate_ids = std::collections::HashSet::new();
    for raw in list {
        if let Ok(offer) = serde_json::from_value::<ClipboardOffer>(raw)
            && validate_limit(&offer).is_ok()
        {
            if offers.iter().any(|other| other.id == offer.id) {
                duplicate_ids.insert(offer.id);
            } else {
                offers.push(offer);
            }
        }
    }
    offers.retain(|offer| !duplicate_ids.contains(&offer.id));
    Ok(offers)
}

struct Reply {
    code: u16,
    length: Option<u64>,
    mime: Option<String>,
}

impl Reply {
    fn read(input: &mut impl BufRead) -> Result<Self> {
        let header = http::read_header(input)?;
        let mut slots = [httparse::EMPTY_HEADER; 64];
        let mut reply = httparse::Response::new(&mut slots);
        ensure!(
            reply.parse(&header)?.is_complete(),
            "Incomplete clipboard HTTP response"
        );
        let mut length = None;
        let mut mime = None;
        for field in reply.headers {
            ensure!(
                !field.name.eq_ignore_ascii_case("Transfer-Encoding")
                    && !field.name.eq_ignore_ascii_case("Content-Encoding"),
                "Unexpected clipboard HTTP encoding"
            );
            if field.name.eq_ignore_ascii_case("Content-Length") {
                ensure!(length.is_none(), "Ambiguous clipboard HTTP length");
                let number = std::str::from_utf8(field.value)?.trim();
                ensure!(
                    !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()),
                    "Invalid clipboard HTTP length"
                );
                length = Some(number.parse()?);
            }
            if field.name.eq_ignore_ascii_case("Content-Type") {
                ensure!(mime.is_none(), "Ambiguous clipboard HTTP content type");
                mime = Some(
                    std::str::from_utf8(field.value)?
                        .trim()
                        .to_ascii_lowercase(),
                );
            }
        }
        Ok(Self {
            code: reply.code.context("Missing clipboard HTTP status")?,
            length,
            mime,
        })
    }

    fn expect(&self, code: u16) -> Result<()> {
        if self.code != code {
            return Err(http::HttpStatus(self.code).into());
        }
        Ok(())
    }

    fn no_body(&self) -> Result<()> {
        ensure!(
            self.length.unwrap_or(0) == 0,
            "Unexpected clipboard HTTP body"
        );
        Ok(())
    }

    fn json(&self, input: &mut impl Read) -> Result<Vec<u8>> {
        ensure!(
            self.mime
                .as_deref()
                .is_some_and(|mime| mime.split(';').next() == Some("application/json")),
            "Expected clipboard JSON response"
        );
        let length = self.length.context("Missing clipboard HTTP length")?;
        ensure!(length <= JSON_LIMIT, "Clipboard metadata is too large");
        let mut body = vec![0; length as usize];
        input.read_exact(&mut body)?;
        Ok(body)
    }
}

impl ClipboardChannel {
    pub fn is_live(&self) -> bool {
        (self.live)()
    }

    /// A second offer may be visible while a previous transfer is being finalized.
    pub fn is_busy_error(error: &anyhow::Error) -> bool {
        error
            .downcast_ref::<http::HttpStatus>()
            .is_some_and(|status| status.0 == 409)
    }

    fn connect(
        &self,
        timeout: Duration,
    ) -> Result<rustls::StreamOwned<rustls::ClientConnection, http::Connection<'static>>> {
        ensure!(self.is_live(), "Сеанс обмена буфером закрыт");
        let connection = http::connect_peer(self.peer, timeout, self.live.clone())?;
        http::open_tls(&self.address, &self.tls, connection)
    }

    fn exchange<T>(
        &self,
        timeout: Duration,
        run: impl FnOnce(
            BufReader<rustls::StreamOwned<rustls::ClientConnection, http::Connection<'static>>>,
        ) -> Result<T>,
    ) -> Result<T> {
        let connection = self.connect(timeout)?;
        http::map_tls_error(run(BufReader::new(connection)))
    }

    fn header(
        &self,
        io: &mut impl Write,
        method: &str,
        path: &str,
        payload: Option<(u64, &str)>,
        expect_continue: bool,
    ) -> Result<()> {
        write!(
            io,
            "{method} {path} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n",
            self.address.authority(false),
            self.peer.port(),
        )?;
        if let Some((length, mime)) = payload {
            write!(io, "Content-Length: {length}\r\nContent-Type: {mime}\r\n")?;
        }
        if expect_continue {
            io.write_all(b"Expect: 100-continue\r\n")?;
        }
        io.write_all(b"\r\n")?;
        Ok(())
    }

    pub fn offers(&self) -> Result<Vec<ClipboardOffer>> {
        self.exchange(CONTROL_TIMEOUT, |mut io| {
            self.header(io.get_mut(), "GET", OFFERS, None, false)?;
            io.get_mut().flush()?;
            let reply = Reply::read(&mut io)?;
            reply.expect(200)?;
            parse_offers(&reply.json(&mut io)?)
        })
    }

    /// Declare metadata only. No payload is sent until the host approves and responds 100.
    pub fn offer(&self, kind: ClipboardKind, name: &str, size: u64) -> Result<String> {
        validate_offer(kind, name, size)?;
        let json = serde_json::to_vec(&OfferRequest { kind, name, size })?;
        self.exchange(CONTROL_TIMEOUT, |mut io| {
            self.header(
                io.get_mut(),
                "POST",
                OFFERS,
                Some((json.len() as u64, "application/json")),
                false,
            )?;
            io.get_mut().write_all(&json)?;
            io.get_mut().flush()?;
            let reply = Reply::read(&mut io)?;
            reply.expect(201)?;
            let created: OfferReply = serde_json::from_slice(&reply.json(&mut io)?)?;
            ensure!(valid_id(&created.id), "Invalid clipboard offer ID");
            Ok(created.id)
        })
    }

    pub fn reject(&self, id: &str) -> Result<()> {
        ensure!(valid_id(id), "Invalid clipboard offer ID");
        self.exchange(CONTROL_TIMEOUT, |mut io| {
            self.header(
                io.get_mut(),
                "DELETE",
                &format!("{OFFERS}/{id}"),
                None,
                false,
            )?;
            io.get_mut().flush()?;
            let reply = Reply::read(&mut io)?;
            // Expiration or rejection by the peer may win the race with this request.
            if reply.code == 404 {
                return Ok(());
            }
            reply.expect(204)?;
            reply.no_body()
        })
    }

    pub fn upload(&self, offer: &ClipboardOffer, mut source: impl Read) -> Result<()> {
        validate_limit(offer)?;
        ensure!(
            offer.direction == ClipboardDirection::Upload
                && offer.status == ClipboardStatus::Approved,
            "Хост ещё не подтвердил получение"
        );
        self.exchange(DATA_TIMEOUT, |mut io| {
            self.header(
                io.get_mut(),
                "POST",
                &format!("{DATA}/{}", offer.id),
                Some((offer.size, offer.kind.mime())),
                true,
            )?;
            io.get_mut().flush()?;
            let reply = Reply::read(&mut io)?;
            reply.expect(100)?;
            reply.no_body()?;
            transfer_exact(&mut source, io.get_mut(), offer.size, self.live.as_ref())?;
            io.get_mut().flush()?;
            let reply = Reply::read(&mut io)?;
            reply.expect(204)?;
            reply.no_body()
        })
    }

    pub fn download(&self, offer: &ClipboardOffer, mut destination: impl Write) -> Result<()> {
        validate_limit(offer)?;
        ensure!(
            offer.direction == ClipboardDirection::Download,
            "Вложение недоступно для скачивания"
        );
        self.exchange(DATA_TIMEOUT, |mut io| {
            self.header(
                io.get_mut(),
                "GET",
                &format!("{DATA}/{}", offer.id),
                None,
                false,
            )?;
            io.get_mut().flush()?;
            let reply = Reply::read(&mut io)?;
            reply.expect(200)?;
            ensure!(
                reply.length == Some(offer.size),
                "Размер вложения отличается от предложения"
            );
            ensure!(
                reply.mime.as_deref() == Some(offer.kind.mime()),
                "Тип вложения отличается от предложения"
            );
            transfer_exact(&mut io, &mut destination, offer.size, self.live.as_ref())
        })
    }
}

fn transfer_exact(
    source: &mut impl Read,
    destination: &mut impl Write,
    size: u64,
    live: &dyn Fn() -> bool,
) -> Result<()> {
    let mut buffer = [0; CHUNK];
    let start = Instant::now();
    let mut transferred = 0;
    while transferred < size {
        ensure!(live(), "Сеанс обмена буфером закрыт");
        let length = (size - transferred).min(CHUNK as u64) as usize;
        let chunk = &mut buffer[..length];
        source.read_exact(chunk)?;
        destination.write_all(chunk)?;
        transferred += length as u64;
        let limit = Duration::from_secs_f64(transferred as f64 / RATE);
        std::thread::sleep(limit.saturating_sub(start.elapsed()));
    }
    ensure!(live(), "Сеанс обмена буфером закрыт");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_rejects_ambiguous_headers_and_transfer_encoding() {
        for headers in [
            "Content-Length: 1\r\nContent-Length: 1\r\n",
            "Content-Length: +1\r\n",
            "Transfer-Encoding: chunked\r\n",
            "Content-Encoding: gzip\r\n",
            "Content-Type: image/png\r\nContent-Type: image/png\r\n",
        ] {
            let response = format!("HTTP/1.1 200 OK\r\n{headers}\r\n");
            assert!(Reply::read(&mut response.as_bytes()).is_err());
        }
    }

    #[test]
    fn buffered_read_preserves_approval_boundary_and_payload() {
        let mut input =
            BufReader::new(&b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n"[..]);
        Reply::read(&mut input).unwrap().expect(100).unwrap();
        Reply::read(&mut input).unwrap().expect(204).unwrap();
    }

    #[test]
    fn bounded_transfer_detects_short_body_and_disconnection() {
        let mut body = Vec::new();
        transfer_exact(&mut &b"1234"[..], &mut body, 4, &|| true).unwrap();
        assert_eq!(body, b"1234");
        assert!(transfer_exact(&mut &b"123"[..], &mut body, 4, &|| true).is_err());
        assert!(transfer_exact(&mut &b"1234"[..], &mut body, 4, &|| false).is_err());
        assert_eq!(body, b"1234");
    }

    #[test]
    fn validates_offer_metadata_and_id() {
        assert!(valid_id("cd4206bf-7bf4-4ac3-87b2-1b40f7da3536"));
        assert!(!valid_id("cd4206bf-7bf4-4ac3-87b2-1b40f7da353/"));
        assert!(validate_offer(ClipboardKind::Png, "clipboard.png", PNG_LIMIT).is_ok());
        assert!(validate_offer(ClipboardKind::Png, "clipboard.png", PNG_LIMIT + 1).is_err());
        assert!(validate_offer(ClipboardKind::Png, "clipboard.png", 32).is_err());
        assert!(validate_offer(ClipboardKind::File, "empty.txt", 0).is_ok());
        assert!(validate_offer(ClipboardKind::File, "line\nbreak", 1).is_err());
        assert!(validate_offer(ClipboardKind::File, &"🌸".repeat(160), 0).is_ok());
        assert!(validate_offer(ClipboardKind::File, &"🌸".repeat(161), 0).is_err());
        assert!(validate_offer(ClipboardKind::File, "../file.txt", 1).is_err());
    }

    #[test]
    fn malformed_and_ambiguous_offers_do_not_hide_unrelated_files() {
        let good = serde_json::json!({
            "id": "cd4206bf-7bf4-4ac3-87b2-1b40f7da3536", "kind": "file", "name": "x.txt",
            "size": 0, "direction": "download", "status": "pending"
        });
        let mut conflict = good.clone();
        conflict["id"] = "cd4206bf-7bf4-4ac3-87b2-1b40f7da3535".into();
        let mut unknown = good.clone();
        unknown["kind"] = "future".into();
        let list = serde_json::to_vec(&[good, conflict.clone(), conflict, unknown]).unwrap();
        let offers = parse_offers(&list).unwrap();
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0].id, "cd4206bf-7bf4-4ac3-87b2-1b40f7da3536");
    }
}
