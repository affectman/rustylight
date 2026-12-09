//! Runs through the public APIs of a real loopback-only Rustyshine server.
#[cfg(feature = "binary_clipboard")]
mod binary_clipboard;
#[cfg(windows)]
mod desktop;
mod extensions;
#[cfg(feature = "loss")]
mod loss;
mod media;
mod reports;
#[cfg(all(windows, feature = "rfi"))]
mod rfi;
#[cfg(feature = "surround")]
mod surround;
use anyhow::{Context, Result, ensure};
use rustylight_host::{Address, Host, HostError, Identity};
use rustyshine_protocol::{
    config::{ApplicationConfig, Config},
    seam::VideoFormat,
    server::ProtocolServer,
};
use std::{
    net::Ipv4Addr,
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

fn server(
    path: &Path,
    base: u16,
    direct: bool,
) -> Result<(ProtocolServer, mpsc::Receiver<String>)> {
    let (requests, receiver) = mpsc::channel();
    let config = Config {
        name: "Rustylight interop".into(),
        address: Ipv4Addr::LOCALHOST,
        base,
        dir: path.to_owned(),
        applications: ["Desktop & Games", "Second game"]
            .into_iter()
            .map(|title| ApplicationConfig {
                title: title.into(),
            })
            .collect(),
    };
    let host = ProtocolServer::start_with_network(
        config,
        |_| vec![VideoFormat::H264, VideoFormat::Hevc],
        || false,
        |_| Ok(()),
        move |label| {
            requests.send(label).expect("fixture receiver dropped");
        },
        None,
        direct,
    )?;
    #[cfg(feature = "native_pen")]
    host.set_pointer_capabilities(|_| true);
    Ok((host, receiver))
}

fn pair(
    host: &ProtocolServer,
    requests: &mpsc::Receiver<String>,
    client: &Host,
    valid: bool,
) -> Result<Vec<u8>> {
    thread::scope(|scope| {
        let worker = scope.spawn(|| client.pair("0251"));
        let request = requests.recv_timeout(Duration::from_secs(10))?;
        host.register_pin(&request, if valid { "0251" } else { "1143" })?;
        worker.join().expect("pair worker panicked")
    })
}

fn main() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let (base, host, events) = (41001..45200)
        .step_by(43)
        .find_map(|base| {
            server(profile.path(), base, false)
                .ok()
                .map(|(host, events)| (base, host, events))
        })
        .context("No test port range available")?;
    let address: Address = format!("127.0.0.1:{base}").parse()?;
    let id = Identity::generate()?;
    let unpaired = Host::new(address.clone(), id.clone(), None)?;
    ensure!(!unpaired.info()?.paired, "Expected new identity");
    let wrong = pair(&host, &events, &unpaired, false).expect_err("Mismatched PIN succeeded");
    ensure!(
        matches!(wrong.downcast_ref(), Some(HostError::PairingProof)) && host.clients().is_empty()
    );
    let pin = pair(&host, &events, &unpaired, true)?;
    let client = Host::new(address.clone(), id, Some(pin.clone()))?;
    ensure!(client.info()?.paired);
    let apps = client.apps()?;
    ensure!(apps.len() == 2 && apps[0].title == "Desktop & Games");
    let session = client.start(apps[0].id, false, 1920, 1080, 60)?;
    ensure!(session.url.starts_with("rtsp://") && client.info()?.busy);
    let collision = client
        .start(apps[0].id, false, 1920, 1080, 60)
        .err()
        .context("Accepted a duplicate launch")?;
    ensure!(matches!(collision.downcast_ref(), Some(HostError::Busy)));
    client.cancel()?;
    ensure!(!client.info()?.busy);
    #[cfg(all(windows, feature = "rfi"))]
    {
        rfi::run(&host, &client, apps[0].id)?;
        println!("Verified reference invalidation and recovery frames under packet loss.");
        return Ok(());
    }
    #[allow(unreachable_code)]
    media::run(&host, &client, apps[0].id)?;
    extensions::run(&host, &events, &client, &address, apps[0].id)?;
    #[cfg(feature = "binary_clipboard")]
    binary_clipboard::run(&host, &client, apps[0].id)?;
    ensure!(host.revoke(&host.clients()[0])?);
    ensure!(!client.info()?.paired);
    ensure!(matches!(
        client.apps().unwrap_err().downcast_ref(),
        Some(HostError::Revoked)
    ));
    let mut app_client = rustylight_app::Client::new(None)?;
    ensure!(!app_client.inspect(&address.to_string())?.paired);
    app_client = rustylight_app::Client::new(Some(&app_client.snapshot()?))?;
    ensure!(
        app_client.saved().len() == 1,
        "Manual host was lost before pairing"
    );
    ensure!(!app_client.inspect(&address.to_string())?.paired);
    for attempt in 0..2 {
        thread::scope(|s| -> Result<()> {
            let pairing = s.spawn(|| app_client.pair("3049"));
            host.register_pin(&events.recv_timeout(Duration::from_secs(12))?, "3049")?;
            pairing.join().expect("app pair thread")?;
            Ok(())
        })?;
        ensure!(app_client.apps()?.len() == 2);
        let alias = format!("localhost:{base}");
        ensure!(app_client.inspect(&alias)?.paired);
        ensure!(
            app_client.saved().len() == 1,
            "Host aliases created duplicate cards"
        );
        app_client = rustylight_app::Client::new(Some(&app_client.snapshot()?))?;
        ensure!(app_client.inspect(&address.to_string())?.paired);
        if attempt == 0 {
            ensure!(host.revoke(&host.clients()[0])?);
            app_client = rustylight_app::Client::new(Some(&app_client.snapshot()?))?;
            ensure!(!app_client.inspect(&address.to_string())?.paired);
        }
    }
    let app_catalog = app_client.apps()?;
    let first = app_catalog[0].id;
    let second = app_catalog[1].id;
    let profile = rustylight_app::Profile::default();
    let options = rustylight_app::StreamOptions::default();
    app_client.start(first, false, profile)?;
    app_client.disconnect();
    let deadline = Instant::now() + Duration::from_secs(10);
    let cancelled = app_client.prepare_resume(first, profile, options, deadline, || false)?;
    ensure!(cancelled().is_err());
    let expired = app_client.prepare_resume(first, profile, options, Instant::now(), || true)?;
    ensure!(expired().is_err());
    let resume = app_client.prepare_resume(first, profile, options, deadline, || true)?;
    app_client = thread::spawn(resume).join().expect("background resume")?;
    ensure!(app_client.stream().is_some());
    app_client.disconnect();
    println!("Verified background resume and rejected cancelled/expired attempts.");
    ensure!(app_client.cancel_expected(second).is_err());
    ensure!(app_client.last().is_some_and(|(_, app, _)| app == first));
    ensure!(app_client.inspect(&address.to_string())?.current_game == first);
    ensure!(
        app_client
            .switch_app(second, second, profile, options)
            .is_err()
    );
    let unsupported = rustylight_app::StreamOptions {
        codec: Some(rustylight_app::VideoCodec::Av1),
        ..options
    };
    ensure!(
        app_client
            .switch_app(second, first, profile, unsupported)
            .is_err()
    );
    ensure!(app_client.inspect(&address.to_string())?.current_game == first);
    let mut stale_client = rustylight_app::Client::new(Some(&app_client.snapshot()?))?;
    ensure!(stale_client.inspect(&address.to_string())?.current_game == first);
    app_client.switch_app(second, first, profile, options)?;
    app_client.disconnect();
    ensure!(stale_client.cancel_expected(first).is_err());
    ensure!(stale_client.last().is_some_and(|(_, app, _)| app == first));
    ensure!(app_client.inspect(&address.to_string())?.current_game == second);
    app_client.cancel_expected(second)?;
    reports::run(&host, &mut app_client, &address.to_string())?;
    println!(
        "Verified a rejected switch preserves the active game and an accepted switch starts the selected game."
    );
    drop(host);
    let replacement_profile = tempfile::tempdir()?;
    let (replacement, events) = server(replacement_profile.path(), base, true)?;
    let changed = client
        .info()
        .err()
        .context("Accepted replacement host certificate")?;
    ensure!(
        matches!(changed.downcast_ref(), Some(HostError::CertificateChanged)),
        "Unexpected TLS error: {changed:#}"
    );
    let alias_changed = app_client
        .inspect(&format!("localhost:{base}"))
        .err()
        .context("Remembered alias accepted replacement certificate")?;
    ensure!(matches!(
        alias_changed.downcast_ref(),
        Some(HostError::CertificateChanged)
    ));
    let fresh_id = Identity::generate()?;
    let unpaired = Host::new(address.clone(), fresh_id.clone(), None)?;
    let pin = pair(&replacement, &events, &unpaired, true)?;
    let pinned = Host::new(address, fresh_id, Some(pin))?;
    media::run(&replacement, &pinned, apps[0].id)?;
    #[cfg(feature = "surround")]
    surround::run(&replacement, &pinned, apps[0].id)?;
    #[cfg(feature = "loss")]
    loss::run(&replacement, &pinned, apps[0].id)?;
    #[cfg(windows)]
    if let Some(exe) = std::env::var_os("RUSTYLIGHT_QA_VIEWER") {
        desktop::run(
            Path::new(&exe),
            &replacement,
            &events,
            &format!("127.0.0.1:{base}"),
        )?;
    }
    println!(
        "Verified PIN mismatch, pairing, mTLS, catalog, launch, busy, cancel, revoke, changed host certificate, and plain/encrypted media sessions."
    );
    Ok(())
}
