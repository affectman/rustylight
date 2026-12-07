use anyhow::{Context, Result, ensure};
use rustylight_host::{ClipboardDirection, ClipboardKind, ClipboardStatus, Host};
use rustylight_stream::{Config, Stream, StreamOptions, extensions};
use rustyshine_protocol::{
    clipboard::{ClipboardProvider, ClipboardUpload, Kind, Offer, OfferSpec},
    seam::SessionEvent,
    server::ProtocolServer,
};
use std::{
    io::{Cursor, Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const CONTENT: &[u8] = b"test binary clipboard\0\xff";
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf8,
    0x1f, 0x00, 0x05, 0x02, 0x02, 0x00, 0xbf, 0xdd, 0x1b, 0x5a, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

#[derive(Default)]
struct Desktop {
    active: AtomicBool,
    received: Arc<Mutex<Vec<u8>>>,
}

struct Upload {
    destination: Arc<Mutex<Vec<u8>>>,
    bytes: Vec<u8>,
}

impl Write for Upload {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.bytes.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl ClipboardUpload for Upload {
    fn commit(self: Box<Self>, check_active: &dyn Fn() -> Result<()>) -> Result<()> {
        check_active()?;
        *self.destination.lock().unwrap() = self.bytes;
        Ok(())
    }
}

impl ClipboardProvider for Desktop {
    fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    fn open_upload(&self, _offer: &Offer) -> Result<Box<dyn ClipboardUpload>> {
        Ok(Box::new(Upload {
            destination: Arc::clone(&self.received),
            bytes: Vec::new(),
        }))
    }

    fn open_download(&self, offer: &Offer) -> Result<Box<dyn Read + Send>> {
        Ok(Box::new(Cursor::new(match offer.kind {
            Kind::Png => PNG,
            Kind::File => CONTENT,
        })))
    }
}

pub fn run(host: &ProtocolServer, client: &Host, app: i32) -> Result<()> {
    session(host, client, app, false)?;
    session(host, client, app, true)?;
    host.set_extensions(0);
    println!(
        "Verified paired HTTPS clipboard, explicit file approval, automatic PNG both ways, one-time IDs and inactive desktop rejection."
    );
    Ok(())
}

fn session(host: &ProtocolServer, client: &Host, app: i32, png_enabled: bool) -> Result<()> {
    let mask = extensions::CLIPBOARD_BINARY
        | if png_enabled {
            extensions::CLIPBOARD
        } else {
            0
        };
    host.set_extensions(mask);
    let events = host.session_event_receiver();
    while events.try_recv().is_ok() {}
    let launch = client.start_session(app, false, (1920, 1080, 60), 2, false, false, false)?;
    let channel = client.clipboard_channel(launch.remote, || true)?;
    ensure!(
        channel.offers().is_err(),
        "Binary clipboard available before PLAY"
    );
    let stream = Stream::connect_with_options(
        Config {
            url: launch.url,
            key: launch.key,
            key_id: launch.key_id,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 10_000,
            hevc: false,
        },
        StreamOptions {
            extensions: mask,
            ..Default::default()
        },
        Some(launch.remote),
    )?;
    let (session, pipes) = loop {
        if let SessionEvent::StreamsStarted {
            generation, pipes, ..
        } = events.recv_timeout(Duration::from_secs(8))?
        {
            break (
                host.clipboard(generation)
                    .context("Missing clipboard session")?,
                pipes,
            );
        }
    };
    let desktop = Arc::new(Desktop::default());
    desktop.active.store(true, Ordering::Release);
    session.set_provider(desktop.clone());
    pipes.ready.store(true, Ordering::Release);

    if png_enabled {
        let id = channel.offer(ClipboardKind::Png, "clipboard.png", PNG.len() as u64)?;
        let offer = channel
            .offers()?
            .into_iter()
            .find(|offer| offer.id == id)
            .context("Lost PNG offer")?;
        ensure!(offer.status == ClipboardStatus::Approved);
        channel.upload(&offer, PNG)?;
        ensure!(*desktop.received.lock().unwrap() == PNG);
        let id = session
            .offer_download(OfferSpec {
                kind: Kind::Png,
                name: "clipboard.png".into(),
                size: PNG.len() as u64,
            })?
            .to_string();
        let offer = channel
            .offers()?
            .into_iter()
            .find(|offer| offer.id == id)
            .context("Lost host PNG offer")?;
        let mut bytes = Vec::new();
        channel.download(&offer, &mut bytes)?;
        ensure!(bytes == PNG);
        drop(stream);
        return client.cancel();
    }
    ensure!(
        channel
            .offer(ClipboardKind::Png, "clipboard.png", 4096)
            .is_err(),
        "PNG offered without clipboard sharing enabled"
    );

    let id = channel.offer(ClipboardKind::File, "photo.bin", CONTENT.len() as u64)?;
    let mut offer = channel
        .offers()?
        .into_iter()
        .find(|offer| offer.id == id)
        .context("Lost upload offer")?;
    ensure!(
        offer.direction == ClipboardDirection::Upload && offer.status == ClipboardStatus::Pending
    );
    offer.status = ClipboardStatus::Approved;
    ensure!(
        channel.upload(&offer, CONTENT).is_err(),
        "Upload bypassed host approval"
    );
    ensure!(desktop.received.lock().unwrap().is_empty());
    session.approve(id.parse()?)?;
    channel.upload(&offer, CONTENT)?;
    ensure!(*desktop.received.lock().unwrap() == CONTENT);
    ensure!(
        channel.upload(&offer, CONTENT).is_err(),
        "Reused upload token"
    );

    let id = session
        .offer_download(OfferSpec {
            kind: Kind::File,
            name: "source.bin".into(),
            size: CONTENT.len() as u64,
        })?
        .to_string();
    let offer = channel
        .offers()?
        .into_iter()
        .find(|offer| offer.id == id)
        .context("Lost download offer")?;
    let mut bytes = Vec::new();
    channel.download(&offer, &mut bytes)?;
    ensure!(bytes == CONTENT);
    ensure!(
        channel.download(&offer, Vec::new()).is_err(),
        "Reused download token"
    );

    desktop.active.store(false, Ordering::Release);
    ensure!(
        channel.offers().is_err(),
        "Clipboard remained available on inactive desktop"
    );
    drop(stream);
    client.cancel()
}
