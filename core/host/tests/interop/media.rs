//! Exercise the public client against Rustyshine's real network listeners and media sender.
use anyhow::{Context, Result, bail, ensure};
use rustylight_host::Host;
use rustylight_stream::{Config, Event, Input, Stream};
use rustyshine_protocol::{
    seam::{EncodedFrame, InputEvent, PcmFrame, SessionEvent},
    server::ProtocolServer,
};
use std::{
    f32::consts::TAU,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

// One 1920x1080 black SDR frame, encoded with libx264 (Annex B, repeated headers).
const IDR: &[u8] = include_bytes!("black-1080p.h264");
const LIMIT: Duration = Duration::from_secs(8);

pub fn run(host: &ProtocolServer, client: &Host, app: i32) -> Result<()> {
    let events = host.session_event_receiver();
    let mut previous = None;
    for resume in [false, true] {
        let launch = client.start(app, resume, 1920, 1080, 60)?;
        if let Some((key, id)) = previous {
            ensure!(
                key != launch.key || id != launch.key_id,
                "resume reused session material"
            );
        }
        previous = Some((launch.key, launch.key_id));
        let stream = Stream::connect(Config {
            url: launch.url,
            key: launch.key,
            key_id: launch.key_id,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 10_000,
            hevc: false,
        })?;
        let deadline = Instant::now() + LIMIT;
        let (generation, pipes, inputs) = loop {
            if let SessionEvent::StreamsStarted {
                generation,
                pipes,
                input,
                application_id,
                ..
            } = events.recv_deadline(deadline)?
            {
                ensure!(application_id == app);
                break (generation, pipes, input);
            }
        };
        pipes.ready.store(true, Ordering::Release);
        pipes
            .recovery
            .recv_deadline(deadline)
            .context("missing startup IDR request")?;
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
                data: IDR.to_vec(),
                is_key_frame: true,
                capture_ts: now,
                ready_ts: now,
                queued_ts: now,
                present_lag: None,
                desktop_updated: true,
            })
            .map_err(|_| anyhow::anyhow!("host video input closed"))?;
        // Independent tones let us check the decoded channels as well as authenticated transport.
        let samples = (0..1920)
            .flat_map(|i| [1000., 3000.].map(|hz| 0.35 * (TAU * hz * i as f32 / 48000.).sin()))
            .collect();
        pipes
            .audio
            .send(PcmFrame { samples })
            .map_err(|_| anyhow::anyhow!("host audio input closed"))?;
        let mut audio = opus::Decoder::new(48_000, opus::Channels::Stereo)?;
        let mut pcm = vec![0.; 5760 * 2];
        let (mut video_ok, mut stereo_ok) = (false, false);
        while !(video_ok && stereo_ok) {
            match stream
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .context("waiting for decoded stereo and complete IDR")?
            {
                Event::Video(frame) => {
                    ensure!(frame == IDR, "assembled video differs from source");
                    video_ok = true;
                }
                Event::Audio(bytes) => {
                    let count = audio.decode_float(&bytes, &mut pcm, false)?;
                    let tone = |channel: usize, hz: f32| {
                        let (mut x, mut y) = (0., 0.);
                        for (i, s) in pcm[..count * 2].chunks_exact(2).enumerate() {
                            let phase = TAU * hz * i as f32 / 48000.;
                            x += s[channel] * phase.cos();
                            y += s[channel] * phase.sin();
                        }
                        x * x + y * y
                    };
                    stereo_ok |= tone(0, 1000.) > 1. + 4. * tone(0, 3000.)
                        && tone(1, 3000.) > 1. + 4. * tone(1, 1000.);
                }
                Event::Error(message) => bail!("transport: {message}"),
                Event::HostEnded(termination) => bail!("transport: {termination}"),
                Event::GamepadRumble { .. }
                | Event::HdrMode(_)
                | Event::GamepadMotionRequest { .. }
                | Event::GamepadTriggerRumble { .. }
                | Event::GamepadLed { .. }
                | Event::GamepadTriggerEffects { .. }
                | Event::Clipboard(_)
                | Event::Displays(_)
                | Event::HostCursor(_)
                | Event::HostBitrate(_)
                | Event::Latency(_)
                | Event::SessionMoved => (),
            }
            ensure!(
                Instant::now() < deadline,
                "timed out, video={video_ok}, stereo={stereo_ok}"
            );
        }
        stream.send(Input::Key {
            code: 65,
            down: true,
        })?;
        ensure!(matches!(
            inputs.recv_deadline(deadline)?.event,
            InputEvent::KeyDown { keycode: 65 }
        ));
        stream.send(Input::Reset)?;
        ensure!(matches!(
            inputs.recv_deadline(deadline)?.event,
            InputEvent::KeyUp { keycode: 65 }
        ));
        stream.send(Input::MouseMove { i: -13, j: 24 })?;
        ensure!(matches!(
            inputs.recv_deadline(deadline)?.event,
            InputEvent::MouseMoveRelative { dx: -13, dy: 24 }
        ));
        stream.send(Input::Gamepad {
            buttons: 0x1000,
            lt: 57,
            rt: 210,
            lx: -1234,
            ly: 987,
            rx: 0,
            ry: 0,
        })?;
        ensure!(matches!(
            inputs.recv_deadline(deadline)?.event,
            InputEvent::GamepadArrival { index: 0, .. }
        ));
        ensure!(
            matches!(inputs.recv_deadline(deadline)?.event, InputEvent::GamepadUpdate(pad)
            if pad.button_flags==0x1000 && pad.left_trigger==57 && pad.right_trigger==210 && pad.left_stick==(-1234,987))
        );
        stream.send(Input::GamepadDisconnect)?;
        ensure!(matches!(
            inputs.recv_deadline(deadline)?.event,
            InputEvent::GamepadDisconnected { index: 0 }
        ));
        #[cfg(feature = "native_pen")]
        {
            use rustyshine_protocol::seam::PointerAction;
            ensure!(
                stream.supports_touch_input(),
                "host did not negotiate native pen and touch"
            );
            stream.send(Input::Pen(rustylight_stream::Pen {
                action: 1,
                tool: 2,
                buttons: 1,
                x: 0.25,
                y: 0.375,
                pressure: 0.75,
                major: 0.125,
                minor: 0.0625,
                rotation: 270,
                tilt: 45,
            }))?;
            ensure!(matches!(inputs.recv_deadline(deadline)?.event,
                InputEvent::Pen { action: PointerAction::Down, tool: 2, buttons: 1, tilt: Some(45), sample }
                if (sample.x, sample.y, sample.pressure, sample.major, sample.minor, sample.rotation)
                    == (0.25, 0.375, 0.75, 0.125, 0.0625, Some(270))));
            stream.send(Input::Touch {
                action: 1,
                pointer: 27,
                x: 0.5,
                y: 0.25,
                pressure: 1.0,
            })?;
            stream.send(Input::ReleaseKeysAndButtons)?;
            let (mut touch_down, mut pen_up, mut touch_up) = (false, false, false);
            while !(touch_down && pen_up && touch_up) {
                match inputs.recv_deadline(deadline)?.event {
                    InputEvent::Touch {
                        action: PointerAction::Down,
                        pointer: 27,
                        sample,
                    } => {
                        ensure!((sample.x, sample.y, sample.pressure) == (0.5, 0.25, 1.0));
                        touch_down = true;
                    }
                    InputEvent::Pen {
                        action: PointerAction::CancelAll,
                        ..
                    } => pen_up = true,
                    InputEvent::Touch {
                        action: PointerAction::CancelAll,
                        ..
                    } => touch_up = true,
                    InputEvent::RefreshPointers => (),
                    other => bail!(
                        "unexpected pointer event kind: {:?}",
                        std::mem::discriminant(&other)
                    ),
                }
            }
            println!(
                "Verified authenticated pen/touch wire reports and focus cancellation (resume={resume})."
            );
            while inputs.try_recv().is_ok() {}
        }
        while pipes.recovery.try_recv().is_ok() {}
        stream.send(Input::Idr)?;
        pipes
            .recovery
            .recv_deadline(deadline)
            .context("host did not receive explicit IDR request")?;
        stream.send(Input::Key {
            code: 66,
            down: true,
        })?;
        ensure!(matches!(
            inputs.recv_deadline(deadline)?.event,
            InputEvent::KeyDown { keycode: 66 }
        ));
        drop(stream);
        ensure!(matches!(
            inputs.recv_deadline(deadline)?.event,
            InputEvent::KeyUp { keycode: 66 }
        ));
        let finish = Instant::now() + LIMIT;
        loop {
            // The event has more to say in a newer host (why the stream ended): this run
            // asks only whose stream it was, and builds against either.
            if matches!(events.recv_deadline(finish)?, SessionEvent::Interrupted { generation: g, .. } if g == generation)
            {
                break;
            }
        }
    }
    client.cancel()?;
    ensure!(!client.info()?.busy);
    Ok(())
}
