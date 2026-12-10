//! Rustyshine extensions end to end: negotiation, clipboard both ways, display list and
//! selection, the host's pointer, microphone packets, a latency probe and a session takeover.
use anyhow::{Context, Result, bail, ensure};
use rustylight_host::{Host, Identity};
use rustylight_stream::{Config, Event, Input, Stream, StreamOptions};
use rustyshine_protocol::{
    extensions as host_ext,
    seam::{
        ClientMessage, CursorImage, CursorUpdate, DisplayInfo, EncodedFrame, EncoderControl,
        HostMessage, SessionEvent,
    },
    server::ProtocolServer,
};
use std::{
    sync::{atomic::Ordering, mpsc},
    time::{Duration, Instant},
};

const IDR: &[u8] = include_bytes!("black-1080p.h264");
const LIMIT: Duration = Duration::from_secs(8);
/// Bits 0–5 and the client-drawn pointer (bit 8). Bits 6 and 7 have scenarios of their own.
const LEGACY_EXTENSIONS: u32 = 0x3f | host_ext::CLIENT_CURSOR;

fn frame(capture: Instant) -> EncodedFrame {
    EncodedFrame {
        #[cfg(feature = "rfi")]
        reference: None,
        #[cfg(windows)]
        queue_trace: None,
        #[cfg(windows)]
        desktop_trace: None,
        data: IDR.to_vec(),
        is_key_frame: true,
        capture_ts: capture,
        ready_ts: capture,
        queued_ts: capture,
        present_lag: None,
        desktop_updated: true,
    }
}

fn connect(client: &Host, app: i32, resume: bool, takeover: bool) -> Result<Stream> {
    let launch = client.start_session(app, resume, (1920, 1080, 60), 2, false, false, takeover)?;
    Stream::connect_with_options(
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
            extensions: LEGACY_EXTENSIONS,
            ..StreamOptions::default()
        },
        Some(launch.remote),
    )
}

/// The next event other than media; video and audio are counted.
fn next_event(stream: &Stream, deadline: Instant) -> Result<Event> {
    loop {
        let event = stream
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .context("waiting for an extension event")?;
        match event {
            Event::Video(_) | Event::Audio(_) | Event::HdrMode(_) => {}
            Event::Error(message) => bail!("transport: {message}"),
            Event::HostEnded(termination) => bail!("transport: {termination}"),
            other => return Ok(other),
        }
    }
}

pub fn run(
    host: &ProtocolServer,
    requests: &mpsc::Receiver<String>,
    client: &Host,
    address: &rustylight_host::Address,
    app: i32,
) -> Result<()> {
    host.set_extensions(host_ext::KNOWN & LEGACY_EXTENSIONS);
    ensure!(
        client.info()?.extensions == LEGACY_EXTENSIONS,
        "host did not offer the extensions"
    );
    let events = host.session_event_receiver();
    while events.try_recv().is_ok() {}
    let stream = connect(client, app, false, false)?;
    ensure!(stream.extensions() == LEGACY_EXTENSIONS);
    let deadline = Instant::now() + LIMIT;
    let (pipes, inputs) = loop {
        if let SessionEvent::StreamsStarted { pipes, input, .. } = events.recv_deadline(deadline)? {
            break (pipes, input);
        }
    };
    ensure!(
        pipes.extensions.mask == LEGACY_EXTENSIONS,
        "ANNOUNCE mask {:#x}",
        pipes.extensions.mask
    );
    pipes
        .extensions
        .bitrate_ceiling_kbps
        .store(10_000, Ordering::Release);
    pipes.ready.store(true, Ordering::Release);
    pipes.recovery.recv_deadline(deadline)?;
    pipes
        .video
        .send(frame(Instant::now()))
        .map_err(|_| anyhow::anyhow!("host video input closed"))?;
    let from_client = &pipes.extensions.from_client;

    let long = "Буфер обмена Rustylight 🎮\n".repeat(400);
    stream.set_clipboard(long.clone())?;
    ensure!(
        from_client.recv_deadline(deadline)? == ClientMessage::Clipboard(long),
        "clipboard text changed in transit"
    );
    pipes
        .extensions
        .to_client
        .send(HostMessage::Clipboard("с хоста".into()))?;
    ensure!(matches!(next_event(&stream, deadline)?, Event::Clipboard(text) if text == "с хоста"));

    let displays = vec![
        DisplayInfo {
            id: 1,
            name: "Экран 1".into(),
            width: 2560,
            height: 1600,
            hz: 120,
            active: true,
            ..Default::default()
        },
        DisplayInfo {
            id: 2,
            name: "Экран 2".into(),
            width: 1920,
            height: 1080,
            hz: 60,
            hdr: true,
            ..Default::default()
        },
    ];
    pipes
        .extensions
        .to_client
        .send(HostMessage::Displays(displays))?;
    ensure!(matches!(next_event(&stream, deadline)?,
        Event::Displays(list) if list.len() == 2 && list[0].active && list[1].hdr && list[1].hz == 60));
    stream.select_display(2)?;
    ensure!(from_client.recv_deadline(deadline)? == ClientMessage::SelectDisplay(2));

    // The pointer: a shape in several chunks, the state that names it, the client's choice.
    let rgba = (0..48 * 48 * 4).map(|i| (i % 251) as u8).collect();
    let arrow = CursorImage::new(48, 48, 3, 5, rgba);
    let pointer = |visible, image: Option<CursorImage>| {
        HostMessage::Cursor(CursorUpdate {
            visible,
            available: true,
            shape: arrow.id,
            image,
        })
    };
    pipes
        .extensions
        .to_client
        .send(pointer(true, Some(arrow.clone())))?;
    let Event::HostCursor(cursor) = next_event(&stream, deadline)? else {
        bail!("expected the host's pointer");
    };
    let image = cursor.image.context("the pointer came without its shape")?;
    ensure!(
        cursor.visible
            && cursor.available
            && (
                image.id,
                image.width,
                image.height,
                image.hot_x,
                image.hot_y
            ) == (arrow.id, 48, 48, 3, 5)
            && image.rgba == arrow.rgba,
        "the pointer changed in transit"
    );
    // A state alone names a shape the client already has.
    pipes.extensions.to_client.send(pointer(false, None))?;
    ensure!(matches!(next_event(&stream, deadline)?,
        Event::HostCursor(hidden) if !hidden.visible && hidden.image.as_ref().is_some_and(|i| i.id == arrow.id)));
    stream.set_cursor_mode(true)?;
    ensure!(from_client.recv_deadline(deadline)? == ClientMessage::CursorMode(true));

    let mut encoder = opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Voip)?;
    let mut packet = [0; 998];
    let length = encoder.encode(&[1000; 480], &mut packet)?;
    stream.send_microphone(7, packet[..length].to_vec())?;
    let ClientMessage::Microphone { sequence, opus } = from_client.recv_deadline(deadline)? else {
        bail!("expected a microphone packet");
    };
    ensure!(
        sequence == 7 && opus == packet[..length],
        "microphone packet changed in transit"
    );
    let mut decoder = opus::Decoder::new(48_000, opus::Channels::Mono)?;
    ensure!(decoder.decode(&opus, &mut [0; 480], false)? == 480);

    // The probe travels right behind the key press; the next changed frame answers it.
    stream.send(Input::Key {
        code: 65,
        down: true,
    })?;
    inputs.recv_deadline(deadline)?;
    std::thread::sleep(Duration::from_millis(30));
    pipes
        .video
        .send(frame(Instant::now()))
        .map_err(|_| anyhow::anyhow!("host video input closed"))?;
    let sample = loop {
        if let Event::Latency(sample) = next_event(&stream, deadline)? {
            break sample;
        }
    };
    ensure!(
        sample.input_to_frame_us >= 25_000 && sample.input_to_frame_us < 2_000_000,
        "implausible probe {sample:?}"
    );
    ensure!(stream.metrics().latency_samples == 1);
    stream.send(Input::Reset)?;

    // Clean loopback reports must never lower the bitrate.
    std::thread::sleep(Duration::from_millis(1500));
    ensure!(
        !pipes
            .recovery
            .try_iter()
            .any(|c| matches!(c, EncoderControl::Bitrate { .. })),
        "bitrate changed without loss"
    );
    let metrics = stream.metrics();
    ensure!(
        metrics.video_packets_expected > 0
            && metrics.video_packets_expected == metrics.video_packets_received,
        "loopback lost packets: {metrics:?}"
    );

    // What the application's decoder reports reaches the host's timeline with the network
    // reports, next to the stream's own pipeline figures.
    let decoder = stream.decoder_report();
    decoder.decode_time(Duration::from_millis(3));
    decoder.decoded(30);
    decoder.dropped(2);
    let heard_by = Instant::now() + Duration::from_secs(5);
    let heard = loop {
        let points = pipes.timeline.lock().unwrap().since(0).0;
        let samples: Vec<_> = points.iter().filter_map(|point| point.client).collect();
        let decoded: u32 = samples.iter().filter_map(|sample| sample.decoded).sum();
        let dropped: u32 = samples
            .iter()
            .filter_map(|sample| sample.decoder_drops)
            .sum();
        if decoded >= 30 && dropped >= 2 {
            ensure!(
                (decoded, dropped) == (30, 2),
                "decoder counts changed in transit: {samples:?}"
            );
            break samples;
        }
        ensure!(
            Instant::now() < heard_by,
            "the host did not hear the decoder report: {samples:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    ensure!(
        heard.iter().all(|sample| sample.queue_drops.is_some()),
        "a report without the pipeline fields: {heard:?}"
    );
    ensure!(
        heard
            .iter()
            .filter_map(|sample| sample.decode_p95_ms)
            .any(|ms| ms == 3.0),
        "decode time lost in transit: {heard:?}"
    );

    // A second paired device continues the session; the first is told and stops.
    let before = host.clients();
    let second = Identity::generate()?;
    let unpaired = Host::new(address.clone(), second.clone(), None)?;
    let pin = super::pair(host, requests, &unpaired, true)?;
    let other = Host::new(address.clone(), second, Some(pin))?;
    ensure!(
        other.info()?.session_elsewhere,
        "other device sees no running session"
    );
    ensure!(
        other.start(app, true, 1920, 1080, 60).is_err(),
        "a plain resume took the session"
    );
    let moved = std::thread::scope(|scope| -> Result<bool> {
        let resumed =
            scope.spawn(|| other.start_session(app, true, (1920, 1080, 60), 2, false, false, true));
        let until = Instant::now() + LIMIT;
        let moved = loop {
            match stream.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Event::SessionMoved) => break true,
                Ok(Event::Error(_)) => break stream.moved(),
                Ok(_) => {}
                Err(error) => bail!("no takeover notice: {error}"),
            }
        };
        resumed.join().expect("takeover thread")?;
        Ok(moved)
    })?;
    ensure!(
        moved && stream.moved(),
        "first device was not told about the takeover"
    );
    ensure!(!other.info()?.session_elsewhere && client.info()?.session_elsewhere);
    drop(stream);
    other.cancel()?;
    ensure!(!other.info()?.busy);
    for fingerprint in host.clients() {
        if !before.contains(&fingerprint) {
            host.revoke(&fingerprint)?;
        }
    }
    host.set_extensions(0);
    println!(
        "Verified Rustyshine extensions: mask negotiation, clipboard both ways, displays, microphone, latency probe ({:.1} ms), clean bitrate, decoder report and session takeover.",
        sample.input_to_frame_us as f64 / 1000.
    );
    Ok(())
}
