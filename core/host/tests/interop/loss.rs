//! Packet loss between Rustyshine and the client (`-Loss`, the client's `fault-injection`
//! feature): 240 frames of several FEC blocks each at 60 fps while the client drops a share of
//! the video packets. FEC has to repair what it can, and the frames it cannot must cost only a
//! few keyframe requests, not one per frame.
use anyhow::{Context, Result, bail, ensure};
use rustylight_host::Host;
use rustylight_stream::{Config, Event, Stream};
use rustyshine_protocol::{
    seam::{EncodedFrame, SessionEvent},
    server::ProtocolServer,
};
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

const FRAMES: usize = 240;

pub fn run(host: &ProtocolServer, client: &Host, app: i32) -> Result<()> {
    let loss: f64 = std::env::var("RUSTYLIGHT_INTEROP_LOSS")
        .ok()
        .and_then(|value| value.parse().ok())
        .context("RUSTYLIGHT_INTEROP_LOSS is not set")?;
    let events = host.session_event_receiver();
    let launch = client.start(app, false, 1920, 1080, 60)?;
    // Only this stream loses packets; the other scenarios check a lossless loopback.
    rustylight_stream::fault::set_video_loss(loss);
    let stream = Stream::connect(Config {
        url: launch.url,
        key: launch.key,
        key_id: launch.key_id,
        width: 1920,
        height: 1080,
        fps: 60,
        bitrate_kbps: 20_000,
        hevc: false,
    })?;
    let deadline = Instant::now() + Duration::from_secs(8);
    let pipes = loop {
        if let SessionEvent::StreamsStarted { pipes, .. } = events.recv_deadline(deadline)? {
            break pipes;
        }
    };
    pipes.ready.store(true, Ordering::Release);
    pipes
        .recovery
        .recv_deadline(deadline)
        .context("missing startup IDR request")?;
    let started = Instant::now();
    let mut requests = 0usize;
    let mut delivered = 0usize;
    // Like an encoder: a keyframe every second and whenever the client asks for one.
    let mut key_next = true;
    for index in 0..FRAMES {
        let key = key_next || index % 60 == 0;
        key_next = false;
        // About 30 KB a frame: several FEC blocks, like a busy 1080p P-frame.
        let mut data = vec![0, 0, 0, 1, if key { 0x65 } else { 0x41 }];
        data.extend((0..30_000).map(|byte| (byte * 31 + index * 7) as u8));
        let now = Instant::now();
        pipes
            .video
            .send(EncodedFrame {
                #[cfg(feature = "rfi")]
                reference: None,
                #[cfg(windows)]
                queue_trace: None,
                #[cfg(windows)]
                desktop_trace: None,
                data,
                is_key_frame: key,
                capture_ts: now,
                ready_ts: now,
                queued_ts: now,
                present_lag: None,
                desktop_updated: true,
            })
            .map_err(|_| anyhow::anyhow!("host video input closed"))?;
        while pipes.recovery.try_recv().is_ok() {
            requests += 1;
            key_next = true;
        }
        let due = started + Duration::from_micros(16_667 * (index as u64 + 1));
        while let Some(left) = due.checked_duration_since(Instant::now()) {
            match stream.recv_timeout(left) {
                Ok(Event::Video(_)) => delivered += 1,
                Ok(Event::Error(message)) => bail!("transport: {message}"),
                Ok(Event::HostEnded(termination)) => bail!("transport: {termination}"),
                _ => {}
            }
        }
    }
    // Let the tail arrive.
    let tail = Instant::now() + Duration::from_millis(300);
    while let Some(left) = tail.checked_duration_since(Instant::now()) {
        if let Ok(Event::Video(_)) = stream.recv_timeout(left) {
            delivered += 1;
        }
    }
    let metrics = stream.metrics();
    let lost = metrics
        .video_packets_expected
        .saturating_sub(metrics.video_packets_received);
    println!(
        "Loss {loss} %: {delivered}/{FRAMES} frames, {} of {} packets lost, {} FEC repairs, {requests} keyframe requests",
        lost, metrics.video_packets_expected, metrics.video_fec_repaired
    );
    ensure!(lost > 0, "no packets were dropped: is fault-injection enabled?");
    ensure!(
        metrics.video_fec_repaired > 0,
        "FEC repaired nothing at {loss} % loss"
    );
    ensure!(
        delivered * 100 >= FRAMES * 60,
        "only {delivered} of {FRAMES} frames arrived"
    );
    // A request per lost frame would be dozens; the throttle allows one per episode.
    ensure!(
        requests <= FRAMES / 8,
        "{requests} keyframe requests for {FRAMES} frames"
    );
    drop(stream);
    rustylight_stream::fault::set_video_loss(0.0);
    client.cancel()?;
    Ok(())
}
