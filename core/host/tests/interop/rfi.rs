//! Reference invalidation (`-Rfi`): Rustyshine announces `refPicInvalidation` (its `nvenc-rfi`
//! feature), the client opts in for HEVC and drops a share of the video packets. This scenario
//! plays the encoder: P-frames carry reference stamps, and when the host asks to invalidate
//! references it sends a recovery frame (wire type 5) instead of a keyframe.
//! Lost frames must reach the host as invalidations, and the recovery frames must resume the
//! picture with few keyframes.
use anyhow::{Context, Result, bail, ensure};
use rustylight_host::Host;
use rustylight_stream::{Config, Event, Stream, StreamOptions};
use rustyshine_protocol::{
    seam::{EncodedFrame, ReferenceFrame, ReferenceStamp, SessionEvent},
    server::ProtocolServer,
};
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

const FRAMES: usize = 300;

pub fn run(host: &ProtocolServer, client: &Host, app: i32) -> Result<()> {
    let loss: f64 = std::env::var("RUSTYLIGHT_INTEROP_LOSS")
        .ok()
        .and_then(|value| value.parse().ok())
        // Below about 5 % FEC repairs nearly everything and nothing is left to invalidate.
        .unwrap_or(10.0);
    let events = host.session_event_receiver();
    let launch = client.start(app, false, 1920, 1080, 60)?;
    rustylight_stream::fault::set_video_loss(loss);
    let stream = Stream::connect_with_options(
        Config {
            url: launch.url,
            key: launch.key,
            key_id: launch.key_id,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 20_000,
            hevc: true,
        },
        StreamOptions {
            reference_invalidation: true,
            ..StreamOptions::default()
        },
        Some(launch.remote),
    )?;
    let deadline = Instant::now() + Duration::from_secs(8);
    let pipes = loop {
        if let SessionEvent::StreamsStarted { pipes, .. } = events.recv_deadline(deadline)? {
            break pipes;
        }
    };
    pipes.ready.store(true, Ordering::Release);
    let encoder = 0x5eed_u128;
    let (mut delivered, mut invalidations, mut recoveries, mut keyframes) = (0, 0, 0, 0);
    // The stream starts with a keyframe the client asks for.
    let mut key_next = true;
    let mut recover_next = false;
    let started = Instant::now();
    for index in 0..FRAMES {
        let (idr, _, reference) = pipes
            .ready
            .drain_reference_frames(pipes.recovery.try_iter());
        key_next |= idr;
        if reference.is_some() {
            invalidations += 1;
            recover_next = true;
        }
        let key = key_next;
        let recovered = recover_next && !key;
        key_next = false;
        recover_next = false;
        keyframes += usize::from(key);
        recoveries += usize::from(recovered);
        // The first byte of an HEVC slice: IDR_W_RADL or TRAIL_R.
        let mut data = vec![0, 0, 0, 1, if key { 0x26 } else { 0x02 }, 0x01];
        data.extend((0..30_000).map(|byte| (byte * 31 + index * 7) as u8));
        let now = Instant::now();
        pipes
            .video
            .send(EncodedFrame {
                reference: Some(ReferenceFrame {
                    stamp: ReferenceStamp {
                        encoder,
                        timestamp: index as u64 + 1,
                    },
                    recovered,
                }),
                queue_trace: None,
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
    let tail = Instant::now() + Duration::from_millis(300);
    while let Some(left) = tail.checked_duration_since(Instant::now()) {
        if let Ok(Event::Video(_)) = stream.recv_timeout(left) {
            delivered += 1;
        }
    }
    rustylight_stream::fault::set_video_loss(0.0);
    let metrics = stream.metrics();
    let lost = metrics
        .video_packets_expected
        .saturating_sub(metrics.video_packets_received);
    println!(
        "RFI at {loss} % loss: {delivered}/{FRAMES} frames, {lost} packets lost, {} FEC repairs, \
         {invalidations} invalidations, {recoveries} recovery frames, {keyframes} keyframes",
        metrics.video_fec_repaired
    );
    ensure!(lost > 0, "no packets were dropped: is fault-injection enabled?");
    ensure!(
        invalidations > 0,
        "the host never received a reference invalidation"
    );
    ensure!(recoveries > 0, "no recovery frame was sent");
    ensure!(
        delivered * 100 >= FRAMES * 85,
        "only {delivered} of {FRAMES} frames arrived"
    );
    // The first keyframe starts the stream; recovery should not need many more.
    ensure!(
        keyframes <= 1 + invalidations,
        "{keyframes} keyframes for {invalidations} invalidations"
    );
    drop(stream);
    client.cancel().context("ending the RFI session")?;
    Ok(())
}
