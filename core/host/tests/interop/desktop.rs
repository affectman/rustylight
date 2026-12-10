//! Optional normal desktop viewer smoke test. A disposable DPAPI profile and loopback-only
//! synthetic host keep the test independent of any installed host or personal pairing.
use anyhow::{Context, Result, ensure};
use rustylight_app::{Client, Profile};
use rustyshine_protocol::{
    seam::{EncodedFrame, PcmFrame, SessionEvent},
    server::ProtocolServer,
};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
    sync::{atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

pub fn run(
    exe: &Path,
    host: &ProtocolServer,
    requests: &mpsc::Receiver<String>,
    address: &str,
) -> Result<()> {
    let dir = tempfile::tempdir()?;
    // The viewer requests its default extensions; the stream must work with them on.
    host.set_extensions(rustyshine_protocol::extensions::KNOWN);
    let mut client = Client::new(None)?;
    ensure!(!client.inspect(address)?.paired);
    thread::scope(|s| -> Result<()> {
        let pair = s.spawn(|| client.pair("9752"));
        host.register_pin(&requests.recv_timeout(Duration::from_secs(12))?, "9752")?;
        pair.join().expect("fixture pairing thread")?;
        Ok(())
    })?;
    let app = client.apps()?.first().context("empty app list")?.id;
    client.set_record_metrics(true);
    let snapshot = client.snapshot()?;
    let mut protect=Command::new("powershell.exe").args(["-NoProfile","-NonInteractive","-Command",
        "Add-Type -AssemblyName System.Security; $m=New-Object IO.MemoryStream; [Console]::OpenStandardInput().CopyTo($m); [IO.File]::WriteAllBytes((Join-Path $env:RUSTYLIGHT_PROFILE_DIR profile.dpapi), [Security.Cryptography.ProtectedData]::Protect($m.ToArray(),$null,[Security.Cryptography.DataProtectionScope]::CurrentUser))"])
        .env("RUSTYLIGHT_PROFILE_DIR",dir.path()).stdin(Stdio::piped()).spawn()?;
    protect
        .stdin
        .take()
        .context("test profile pipe")?
        .write_all(&snapshot)?;
    ensure!(protect.wait()?.success(), "DPAPI test profile setup failed");
    let stats = dir.path().join("stats.log");
    let events = host.session_event_receiver();
    let mut viewer = Command::new(exe)
        .args([
            "--viewer",
            address,
            &app.to_string(),
            "launch",
            &serde_json::to_string(&Profile::default())?,
        ])
        .env("RUSTYLIGHT_PROFILE_DIR", dir.path())
        .env("RUSTYLIGHT_STATS", &stats)
        .env("RUSTYLIGHT_STREAM_SECONDS", "8")
        .env("RUSTYLIGHT_TEST_HIDDEN", "1")
        .env("RUSTYLIGHT_TEST_SHOW_METRICS", "1")
        // The viewer's loop stops for two seconds, like a window being dragged: frames still
        // reach the decoding thread from the stream's own thread and are shown.
        .env("RUSTYLIGHT_TEST_STALL_MS", "2000")
        .stderr(Stdio::piped())
        .spawn()?;
    let until = Instant::now() + Duration::from_secs(25);
    let mut started = false;
    let mut negotiated = 0;
    let mut pipes = None;
    let mut next = Instant::now();
    loop {
        if let Some(status) = viewer.try_wait()? {
            let out = viewer.wait_with_output()?;
            ensure!(
                status.success(),
                "viewer: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            break;
        }
        if Instant::now() >= until {
            viewer.kill()?;
            viewer.wait()?;
            anyhow::bail!("desktop smoke timeout");
        }
        if let Ok(SessionEvent::StreamsStarted { pipes: p, .. }) = events.try_recv() {
            p.ready.store(true, Ordering::Release);
            negotiated = p.extensions.mask;
            p.extensions
                .bitrate_ceiling_kbps
                .store(18_000, Ordering::Release);
            pipes = Some(p);
            started = true;
            next = Instant::now();
        }
        if let Some(p) = pipes.as_ref()
            && Instant::now() >= next
        {
            let now = Instant::now();
            let _ = p.video.try_send(EncodedFrame {
                #[cfg(feature = "rfi")]
                reference: None,
                #[cfg(windows)]
                queue_trace: None,
                #[cfg(windows)]
                desktop_trace: None,
                data: include_bytes!("black-1080p.h264").to_vec(),
                is_key_frame: true,
                capture_ts: now,
                ready_ts: now,
                queued_ts: now,
                present_lag: None,
                desktop_updated: true,
            });
            let _ = p.audio.try_send(PcmFrame {
                samples: vec![0.01; 1600],
            });
            next += Duration::from_nanos(1_000_000_000 / 60);
        }
        thread::sleep(Duration::from_millis(1));
    }
    ensure!(started);
    // The viewer's decoder told the host, through the network reports, what it did with
    // the frames.
    let decoded: u32 = pipes
        .as_ref()
        .map(|p| p.timeline.lock().unwrap().since(0).0)
        .unwrap_or_default()
        .iter()
        .filter_map(|point| point.client?.decoded)
        .sum();
    ensure!(
        decoded > 0,
        "the viewer's decoder report never reached the host"
    );
    host.set_extensions(0);
    // The restart of the host computer and the session reports go over HTTPS, outside a
    // stream: the viewer never announces them.
    let streamed = rustyshine_protocol::extensions::KNOWN
        & !(rustyshine_protocol::extensions::MICROPHONE
            | rustyshine_protocol::extensions::REMOTE_RESTART
            | rustyshine_protocol::extensions::CLIENT_REPORTS);
    ensure!(
        negotiated == streamed,
        "viewer negotiated extensions {negotiated:#x}"
    );
    let reports: Vec<_> =
        std::fs::read_dir(dir.path().join("logs"))?.collect::<std::io::Result<_>>()?;
    ensure!(reports.len() == 1, "Expected one session report");
    let report = std::fs::read_to_string(reports[0].path())?;
    let records: Vec<serde_json::Value> = report
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    ensure!(records.first().context("no metrics header")?["type"] == "header");
    ensure!(records.last().context("no metrics summary")?["type"] == "summary");
    ensure!(
        records.last().unwrap()["video_received"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
    ensure!(
        !report.contains("BEGIN PRIVATE") && !report.contains(address),
        "Sensitive report content"
    );
    let log = std::fs::read_to_string(stats)?;
    let row = log.lines().last().context("desktop produced no stats")?;
    let rate = row
        .split_whitespace()
        .find_map(|kv| kv.strip_prefix("video_present_submissions_fps="))
        .context("missing submission rate")?
        .parse::<f64>()?;
    ensure!(
        rate >= 54.,
        "desktop video submission rate below 54 FPS (a 2 s stall of the viewer's loop included): {row}"
    );
    println!("Windows viewer, synthetic H.264 1080p60: {row} host_heard_decoded={decoded}");
    let cli = exe.with_file_name("rustylight-cli.exe");
    if cli.is_file() {
        ensure!(client.inspect(address)?.current_game == app);
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.path().join("launcher.lock"))?;
        lock.try_lock()?;
        let saved = dir.path().join("profile.dpapi");
        let before = std::fs::read(&saved)?;
        let result = Command::new(cli)
            .args(["quit", address])
            .env("RUSTYLIGHT_PROFILE_DIR", dir.path())
            .output()?;
        ensure!(
            result.status.success(),
            "CLI quit: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        ensure!(!client.inspect(address)?.busy);
        ensure!(
            std::fs::read(saved)? == before,
            "CLI quit overwrote a locked profile"
        );
        println!("Verified CLI quit with an active game and a locked profile.");
    }
    Ok(())
}
