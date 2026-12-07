use anyhow::{Context, Result, bail, ensure};
use rustylight_app::{Client, Event, Input, Profile, StreamOptions, VideoCodec};
use std::{
    thread,
    time::{Duration, Instant},
};

fn observe(client: &Client, hdr: bool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let (mut video, mut audio) = (0, 0);
    let mut hdr_metadata = false;
    while Instant::now() < deadline {
        match client.poll(Duration::from_millis(250))? {
            Some(Event::Video(_)) => video += 1,
            Some(Event::Audio(_)) => audio += 1,
            Some(Event::HdrMode(mode)) if mode.enabled => {
                hdr_metadata |= mode.metadata.is_some();
            }
            Some(Event::Error(message)) => bail!(
                "stream interrupted after {video} video units and {audio} Opus packets: {message}"
            ),
            _ => (),
        }
        if video >= 30 && audio >= 20 && (!hdr || hdr_metadata) {
            break;
        }
    }
    println!(
        "Received {video} video access units and {audio} Opus packets (HDR metadata={hdr_metadata})"
    );
    ensure!(video >= 30 && audio >= 20, "Insufficient media received");
    ensure!(!hdr || hdr_metadata, "Missing Sunshine HDR10 metadata");
    Ok(())
}

fn main() -> Result<()> {
    let port: u16 = std::env::args()
        .nth(1)
        .context("Missing loopback port")?
        .parse()?;
    let control_only = std::env::args().any(|arg| arg == "--control-only");
    let encrypted = std::env::args().any(|arg| arg == "--encrypted");
    let hdr = std::env::args().any(|arg| arg == "--hdr");
    let fixture = std::env::args().nth(2).context("Missing fixture ID")?;
    let address = format!("127.0.0.1:{port}");
    let mut client = Client::new(None)?;
    let info = client.inspect(&address).context("Sunshine serverinfo")?;
    ensure!(
        info.sunshine && !info.paired && info.name == format!("Rustylight fixture {fixture}"),
        "Expected an isolated, unpaired Sunshine fixture"
    );
    client.pair("4286").context("PIN pairing")?;
    let mut client = Client::new(Some(&client.snapshot()?))?;
    ensure!(
        client.inspect(&address)?.paired,
        "Pin was lost after restart"
    );
    let desktop = client
        .apps()?
        .into_iter()
        .find(|app| app.title == "Desktop")
        .context("Missing Desktop")?;
    ensure!(
        client.app_asset(desktop.id)?.is_some(),
        "Missing Desktop cover"
    );
    println!("Verified Sunshine PIN, pinned TLS, catalog and cover art");
    if control_only {
        return Ok(());
    }

    let options = StreamOptions {
        codec: hdr.then_some(VideoCodec::Hevc),
        hdr,
        local_audio: true,
        require_full_encryption: encrypted,
        ..StreamOptions::default()
    };
    client
        .start_with_options(desktop.id, false, Profile::default(), options)
        .context("Sunshine launch and start")?;
    let result = (|| {
        observe(&client, hdr)?;
        client.send(Input::Reset)?;
        client.disconnect();
        thread::sleep(Duration::from_millis(750));
        client
            .start_with_options(desktop.id, true, Profile::default(), options)
            .context("Sunshine resume")?;
        observe(&client, hdr)
    })();
    let canceled = client.cancel();
    result?;
    canceled?;
    let video = if hdr {
        "HEVC Main10 HDR10 with metadata"
    } else {
        "H.264"
    };
    println!(
        "Verified Sunshine {video} 1080p60 stereo launch, disconnect, resume and cancel (full encryption={encrypted})"
    );
    Ok(())
}
