//! Loopback Rustyshine for checking the Android client in the emulator (10.0.2.2 → 127.0.0.1).
//! The PIN shown by the client is read from `pin.txt` next to this crate; synthetic black H.264
//! frames at 60 fps and silent stereo audio are streamed until the session ends. Keys, mouse
//! moves and mouse buttons from the client are printed as `input @<ms> …` lines for the smoke test.
use anyhow::Result;
use rustyshine_protocol::{
    config::{ApplicationConfig, Config},
    seam::{EncodedFrame, InputEvent, PcmFrame, SessionEvent, VideoFormat},
    server::ProtocolServer,
};
use std::{
    net::Ipv4Addr,
    path::Path,
    sync::{atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

const IDR: &[u8] = include_bytes!("../interop/black-1080p.h264");

/// The host keeps mouse buttons as evdev codes (BTN_LEFT 0x110 …).
fn button_name(button: u32) -> String {
    match button {
        0x110 => "left".into(),
        0x111 => "right".into(),
        0x112 => "middle".into(),
        other => format!("0x{other:x}"),
    }
}

fn main() -> Result<()> {
    let base: u16 = std::env::args().nth(1).map_or(Ok(48989), |a| a.parse())?;
    let address: Ipv4Addr = std::env::args().nth(2).map_or(Ok(Ipv4Addr::LOCALHOST), |a| a.parse())?;
    let profile = tempfile::tempdir()?;
    let (requests, pins) = mpsc::channel::<String>();
    let host = ProtocolServer::start_with_network(
        Config {
            name: "Rustylight lab".into(),
            address,
            base,
            dir: profile.path().to_owned(),
            applications: ["Desktop", "Night Track", "Northern Frontier"]
                .into_iter()
                .map(|title| ApplicationConfig {
                    title: title.into(),
                })
                .collect(),
        },
        |_| vec![VideoFormat::H264, VideoFormat::Hevc],
        || false,
        |_| Ok(()),
        move |label| {
            let _ = requests.send(label);
        },
        None,
        false,
    )?;
    println!("lab host on {address}:{base}");
    let pin_file = Path::new(env!("CARGO_MANIFEST_DIR")).join("pin.txt");
    let events = host.session_event_receiver();
    loop {
        if let Ok(label) = pins.try_recv() {
            println!("pairing request {label}; waiting for pin.txt");
            let _ = std::fs::remove_file(&pin_file);
            let deadline = Instant::now() + Duration::from_secs(120);
            while Instant::now() < deadline {
                if let Ok(pin) = std::fs::read_to_string(&pin_file) {
                    let pin = pin.trim().to_owned();
                    if pin.len() == 4 {
                        println!("register pin {pin}: {:?}", host.register_pin(&label, &pin).err());
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
        match events.recv_timeout(Duration::from_millis(200)) {
            Ok(SessionEvent::StreamsStarted {
                pipes,
                application_id,
                input,
                ..
            }) => {
                println!("stream started for app {application_id}");
                thread::spawn(move || {
                    let start = Instant::now();
                    for received in input.iter() {
                        let event = match received.event {
                            InputEvent::KeyDown { keycode } => format!("key-down 0x{keycode:02x}"),
                            InputEvent::KeyUp { keycode } => format!("key-up 0x{keycode:02x}"),
                            InputEvent::MouseMoveRelative { dx, dy } => format!("move {dx} {dy}"),
                            InputEvent::MouseButtonDown { button } => format!("button-down {}", button_name(button)),
                            InputEvent::MouseButtonUp { button } => format!("button-up {}", button_name(button)),
                            _ => continue,
                        };
                        println!("input @{} {event}", start.elapsed().as_millis());
                    }
                });
                pipes.ready.store(true, Ordering::Release);
                let video = pipes.video.clone();
                let audio = pipes.audio.clone();
                thread::spawn(move || {
                    let start = Instant::now();
                    let mut frames = 0u64;
                    loop {
                        let now = Instant::now();
                        let frame = EncodedFrame {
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
                        };
                        if video.send(frame).is_err() {
                            break;
                        }
                        if frames % 3 == 0 {
                            // 3 × 16.7 ms of stereo silence at 48 kHz per 50 ms.
                            let _ = audio.send(PcmFrame {
                                samples: vec![0.; 2400 * 2],
                            });
                        }
                        frames += 1;
                        let next = start + Duration::from_micros(16_667 * frames);
                        thread::sleep(next.saturating_duration_since(Instant::now()));
                    }
                    println!("stream stopped after {frames} frames");
                });
            }
            Ok(other) => println!("session event: {}", std::any::type_name_of_val(&other)),
            Err(_) => {}
        }
    }
}
