use super::*;
use crate::{session::needs_full_encryption, state::*};

#[test]
fn full_encryption_is_required_for_public_and_shared_routes() {
    for host in [
        "198.51.100.2",
        "2001:db8::2",
        "100.80.1.2",
        "fd7a:115c:a1e0::5",
        "::ffff:198.51.100.2",
    ] {
        assert!(needs_full_encryption(host.parse().unwrap()), "{host}");
    }
    for host in [
        "127.0.0.1",
        "::1",
        "192.168.1.2",
        "::ffff:10.1.0.2",
        "fd00::2",
        "fe80::2",
    ] {
        assert!(!needs_full_encryption(host.parse().unwrap()), "{host}");
    }
}
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

/// A loopback listener on a port `Address` takes as a base port. Near the top of its ephemeral
/// range the system hands out ports above that range, several in a row.
fn base_port_listener() -> TcpListener {
    for _ in 0..100 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        if rustylight_host::Address::BASE_PORTS.contains(&listener.local_addr().unwrap().port()) {
            return listener;
        }
    }
    panic!("no free loopback port in the base range");
}

fn unpaired_host(requests: usize) -> (String, std::thread::JoinHandle<()>) {
    let socket = base_port_listener();
    let address = socket.local_addr().unwrap().to_string();
    let server = std::thread::spawn(move || {
        for _ in 0..requests {
            let (mut stream, _) = socket.accept().unwrap();
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            loop {
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                line.clear();
            }
            let xml = r#"<root status_code="200"><hostname>VPN workstation</hostname><uniqueid>remembered-host</uniqueid><ServerCodecModeSupport>257</ServerCodecModeSupport><MaxLumaPixelsHEVC>8294400</MaxLumaPixelsHEVC><state>RUSTYSHINE_SERVER_FREE</state><currentgame>0</currentgame><PairStatus>0</PairStatus></root>"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{xml}",
                xml.len()
            )
            .unwrap();
        }
    });
    (address, server)
}

#[test]
fn manual_host_survives_restart_before_pairing_and_can_be_forgotten() {
    let (address, server) = unpaired_host(2);
    let mut client = Client::new(None).unwrap();
    assert!(!client.inspect(&address).unwrap().paired);
    assert_eq!(
        client.saved(),
        vec![("VPN workstation".into(), address.clone())]
    );
    let mut restored = Client::new(Some(&client.snapshot().unwrap())).unwrap();
    assert_eq!(restored.saved(), client.saved());
    assert!(!restored.inspect(&address).unwrap().paired);
    assert!(restored.apps().is_err());
    restored.forget(&address).unwrap();
    assert!(restored.saved().is_empty());
    assert!(
        Client::new(Some(&restored.snapshot().unwrap()))
            .unwrap()
            .saved()
            .is_empty()
    );
    server.join().unwrap();
}

#[test]
fn old_profile_without_remembered_hosts_is_accepted() {
    let client = Client::new(None).unwrap();
    let mut data: serde_json::Value = serde_json::from_slice(&client.snapshot().unwrap()).unwrap();
    data.as_object_mut().unwrap().remove("remembered");
    data.as_object_mut().unwrap().remove("profile");
    data.as_object_mut().unwrap().remove("record_metrics");
    assert!(
        Client::new(Some(&serde_json::to_vec(&data).unwrap()))
            .unwrap()
            .saved()
            .is_empty()
    );
}

#[test]
fn stream_preferences_survive_restart_and_reject_invalid_changes() {
    let mut client = Client::new(None).unwrap();
    client.set_profile(Profile::gaming()).unwrap();
    let restored = Client::new(Some(&client.snapshot().unwrap())).unwrap();
    assert_eq!(restored.profile(), Profile::gaming());
    assert!(
        client
            .set_profile(Profile {
                fps: 0,
                ..Profile::default()
            })
            .is_err()
    );
    assert_eq!(client.profile(), Profile::gaming());
}

#[test]
fn diagnostic_recording_is_opt_in_and_survives_restart() {
    let mut client = Client::new(None).unwrap();
    assert!(!client.record_metrics());
    client.set_record_metrics(true);
    let restored = Client::new(Some(&client.snapshot().unwrap())).unwrap();
    assert!(restored.record_metrics());
    client.set_record_metrics(false);
    assert!(
        !Client::new(Some(&client.snapshot().unwrap()))
            .unwrap()
            .record_metrics()
    );
}

#[test]
fn same_computer_has_one_card_with_its_latest_manual_address() {
    let mut client = Client::new(None).unwrap();
    for address in ["192.168.1.1:47989", "10.8.0.1:47989"] {
        client.state.remembered.push(Remembered {
            id: "same".into(),
            name: "Workstation".into(),
            address: address.into(),
        });
    }
    assert_eq!(
        client.saved(),
        vec![("Workstation".into(), "10.8.0.1:47989".into())]
    );
}

#[test]
fn background_status_does_not_select_or_pair_a_host() {
    let (address, server) = unpaired_host(2);
    let mut client = Client::new(None).unwrap();
    client.inspect(&address).unwrap();
    let previous = client.snapshot().unwrap();
    let statuses = client.host_statuses();
    assert_eq!(statuses.len(), 1);
    assert!(!statuses[0].info.as_ref().unwrap().paired);
    assert!(statuses[0].error.is_none());
    assert_eq!(client.snapshot().unwrap(), previous);
    assert_eq!(client.selected.as_ref().unwrap().info.address, address);
    server.join().unwrap();
    let statuses = client.host_statuses();
    assert!(statuses[0].info.is_none());
    assert!(statuses[0].error.is_some());
    assert_eq!(client.saved().len(), 1);
}

#[test]
fn forgetting_an_alias_removes_the_same_host_and_its_last_session() {
    let mut client = Client::new(None).unwrap();
    client.state.hosts.push(Trusted {
        id: "same".into(),
        name: "Host".into(),
        address: "10.0.0.1:47989".into(),
        cert: vec![],
        mac: None,
    });
    for address in ["10.0.0.1:47989", "192.168.1.1:47989"] {
        client.state.remembered.push(Remembered {
            id: "same".into(),
            name: "Host".into(),
            address: address.into(),
        });
    }
    client.state.last = Some(("10.0.0.1:47989".into(), 1, Profile::default()));
    client.forget("192.168.1.1").unwrap();
    assert!(client.saved().is_empty());
    assert!(client.state.hosts.is_empty());
    assert!(client.last().is_none());
}

#[test]
fn only_supported_profiles_can_launch() {
    assert!(Profile::default().validate().is_ok());
    assert!(Profile::gaming().validate().is_ok());
    assert!(
        Profile {
            width: 1921,
            ..Profile::default()
        }
        .validate()
        .is_err()
    );
    assert!(
        Profile {
            fps: 361,
            ..Profile::default()
        }
        .validate()
        .is_err()
    );
    assert!(
        Profile {
            fps: 0,
            ..Profile::default()
        }
        .validate()
        .is_err()
    );
}

#[test]
fn codec_selection_intersects_order_host_color_modes_and_client_decoder() {
    let choices = [VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264];
    let sdr = StreamOptions::default();
    assert_eq!(
        select_video(0x10101, sdr, choices, |codec| codec != VideoCodec::Av1),
        Some(VideoCodec::Hevc)
    );
    let hdr = StreamOptions { hdr: true, ..sdr };
    assert_eq!(
        select_video(0x10301, hdr, choices, |_| true),
        Some(VideoCodec::Hevc)
    );
    let hdr_444 = StreamOptions {
        chroma_444: true,
        ..hdr
    };
    assert_eq!(select_video(0x10301, hdr_444, choices, |_| true), None);
    assert_eq!(select_video(0x101, sdr, [VideoCodec::Av1], |_| true), None);
}
#[test]
fn corrupt_saved_identity_is_not_silently_replaced() {
    assert!(Client::new(Some(b"bad")).is_err());
}

/// The stored profile is read by every later version: its field names are a file format.
#[test]
fn the_stored_snapshot_keeps_its_field_names_and_reads_without_the_newer_ones() {
    let mut client = Client::new(None).unwrap();
    client.state.hosts.push(Trusted {
        id: "id".into(),
        name: "PC".into(),
        address: "192.168.1.5:47989".into(),
        cert: vec![1, 2],
        mac: Some([1, 2, 3, 4, 5, 6]),
    });
    client.state.remembered.push(Remembered {
        id: "id".into(),
        name: "PC".into(),
        address: "10.0.0.5:47989".into(),
    });
    client.state.last = Some(("192.168.1.5:47989".into(), 7, Profile::gaming()));
    client.state.host_names.insert("id".into(), "Desk".into());
    let snapshot: serde_json::Value = serde_json::from_slice(&client.snapshot().unwrap()).unwrap();
    let keys = |value: &serde_json::Value| {
        let mut keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(
        keys(&snapshot),
        [
            "host_names",
            "hosts",
            "identity",
            "last",
            "last_options",
            "profile",
            "record_metrics",
            "remembered"
        ]
    );
    assert_eq!(
        keys(&snapshot["hosts"][0]),
        ["address", "cert", "id", "mac", "name"]
    );
    assert_eq!(keys(&snapshot["remembered"][0]), ["address", "id", "name"]);
    assert_eq!(
        keys(&snapshot["profile"]),
        ["bitrate_kbps", "fps", "height", "hevc", "width"]
    );
    assert_eq!(snapshot["last"][1], 7);
    // A snapshot from before these fields existed still loads, with their defaults.
    let mut old = snapshot.clone();
    for newer in [
        "remembered",
        "profile",
        "record_metrics",
        "last_options",
        "host_names",
    ] {
        old.as_object_mut().unwrap().remove(newer);
    }
    old["hosts"][0].as_object_mut().unwrap().remove("mac");
    let restored = Client::new(Some(&serde_json::to_vec(&old).unwrap())).unwrap();
    assert_eq!(restored.profile(), Profile::default());
    assert_eq!(restored.last().map(|(_, app, _)| app), Some(7));
    assert!(!restored.record_metrics());
}

#[test]
fn a_session_saved_over_a_newer_profile_keeps_what_the_launcher_changed() {
    let trusted = |id: &str, address: &str| Trusted {
        id: id.into(),
        name: id.into(),
        address: address.into(),
        cert: vec![1, 2, 3],
        mac: None,
    };
    let start = {
        let mut client = Client::new(None).unwrap();
        client.state.hosts.push(trusted("desk", "10.0.0.1:47989"));
        client.snapshot().unwrap()
    };
    // The player reads the profile and records its session.
    let mut player = Client::new(Some(&start)).unwrap();
    player.state.last = Some(("10.0.0.1:47989".into(), 7, Profile::default()));
    player.state.last_options.hdr = true;
    // Meanwhile the launcher pairs another computer.
    let mut launcher = Client::new(Some(&start)).unwrap();
    launcher.state.hosts.push(trusted("tv", "10.0.0.2:47989"));
    let merged = Client::new(Some(
        &player.snapshot_over(&launcher.snapshot().unwrap()).unwrap(),
    ))
    .unwrap();
    assert_eq!(merged.state.hosts.len(), 2, "the new pairing survives");
    assert_eq!(merged.last().map(|(_, app, _)| app), Some(7));
    assert!(merged.last_options().hdr);
    // A last session on a computer the launcher forgot is not brought back.
    launcher.forget("10.0.0.1").unwrap();
    let merged = Client::new(Some(
        &player.snapshot_over(&launcher.snapshot().unwrap()).unwrap(),
    ))
    .unwrap();
    assert!(merged.last().is_none());
    assert_eq!(merged.state.hosts.len(), 1);
}
