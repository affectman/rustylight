//! Rustylight's side of the extension contract with Rustyshine.
//!
//! The file is the host's `protocol/extensions-contract.json`, generated from the host's code:
//! the copy in `core/stream/tests/`, or the file `RUSTYSHINE_CONTRACT` names. CI passes the
//! file of Rustyshine's `main`, and Rustyshine's CI runs these tests with the file of its pull
//! request, so a change on either side that the other does not share fails before it is
//! merged. A message or capability this client does not implement is not checked: a newer
//! host may offer more.
use super::*;
use serde_json::Value;

fn contract() -> Value {
    let path = std::env::var("RUSTYSHINE_CONTRACT").unwrap_or_else(|_| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/rustyshine-extensions-contract.json"
        )
        .into()
    });
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"));
    serde_json::from_str(&text).unwrap()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
        .collect()
}

fn number(value: &Value) -> u64 {
    value
        .as_u64()
        .unwrap_or_else(|| panic!("not a number: {value}"))
}

fn payload(file: &Value, name: &str) -> (Value, Vec<u8>) {
    let entry = file["payloads"][name].clone();
    let bytes = unhex(entry["hex"].as_str().unwrap());
    (entry, bytes)
}

#[test]
fn the_capabilities_are_the_hosts() {
    let file = contract();
    for (name, capability) in [
        ("adaptive_bitrate", ADAPTIVE_BITRATE),
        ("clipboard", CLIPBOARD),
        ("latency_probe", LATENCY_PROBE),
        ("session_takeover", SESSION_TAKEOVER),
        ("display_select", DISPLAY_SELECT),
        ("microphone", MICROPHONE),
        ("binary_clipboard", CLIPBOARD_BINARY),
        ("client_cursor", CLIENT_CURSOR),
    ] {
        let bit = number(&file["capability_bits"][name]);
        assert_eq!(1u32 << bit, capability, "{name}");
    }
    let known = file["known_capabilities"].as_str().unwrap();
    let known = u32::from_str_radix(known.trim_start_matches("0x"), 16).unwrap();
    assert_eq!(
        KNOWN & !known,
        0,
        "the client announces a capability the host lacks"
    );
}

#[test]
fn the_message_kinds_are_the_hosts() {
    let file = contract();
    for (name, kind) in [
        ("network_report", NETWORK_REPORT),
        ("bitrate_changed", BITRATE_CHANGED),
        ("clipboard_text", CLIPBOARD_TEXT),
        ("probe", PROBE),
        ("probe_ack", PROBE_ACK),
        ("session_moved", SESSION_MOVED),
        ("displays", DISPLAYS),
        ("select_display", SELECT_DISPLAY),
        ("microphone_audio", MICROPHONE_AUDIO),
        ("cursor_shape", CURSOR_SHAPE),
        ("cursor_state", CURSOR_STATE),
        ("cursor_mode", CURSOR_MODE),
    ] {
        let host = file["messages"][name]["kind"]
            .as_str()
            .unwrap_or_else(|| panic!("{name}"));
        assert_eq!(host, format!("0x{kind:04x}"), "{name}");
    }
}

#[test]
fn the_limits_are_the_hosts() {
    let limits = contract()["limits"].clone();
    assert_eq!(number(&limits["clipboard_bytes"]), CLIPBOARD_LIMIT as u64);
    assert_eq!(number(&limits["chunk_bytes"]), CHUNK as u64);
    assert_eq!(number(&limits["cursor_side"]), u64::from(CURSOR_SIDE));
}

#[test]
fn the_hosts_payloads_decode_here() {
    let file = contract();

    let (shape, bytes) = payload(&file, "cursor_shape");
    let image = CursorImage::parse(&bytes).expect("cursor shape");
    assert_eq!(u64::from(image.id), number(&shape["id"]));
    assert_eq!(u64::from(image.width), number(&shape["width"]));
    assert_eq!(u64::from(image.height), number(&shape["height"]));
    assert_eq!(u64::from(image.hot_x), number(&shape["hot_x"]));
    assert_eq!(u64::from(image.hot_y), number(&shape["hot_y"]));
    assert_eq!(image.rgba, unhex(shape["rgba"].as_str().unwrap()));

    let (state, bytes) = payload(&file, "cursor_state");
    let mut shapes = CursorShapes::default();
    shapes.insert(image);
    let cursor = shapes.state(&bytes).expect("cursor state");
    assert_eq!(cursor.visible, state["visible"]);
    assert_eq!(cursor.available, state["available"]);
    assert_eq!(
        cursor.image.map(|image| u64::from(image.id)),
        Some(number(&state["shape"]))
    );

    let (displays, bytes) = payload(&file, "displays");
    let parsed = parse_displays(&bytes).expect("displays");
    let expected = displays["displays"].as_array().unwrap();
    assert_eq!(parsed.len(), expected.len());
    for (display, host) in parsed.iter().zip(expected) {
        assert_eq!(u64::from(display.id), number(&host["id"]));
        assert_eq!(display.name, host["name"].as_str().unwrap());
        assert_eq!(u64::from(display.width), number(&host["width"]));
        assert_eq!(u64::from(display.height), number(&host["height"]));
        assert_eq!(u64::from(display.hz), number(&host["hz"]));
        assert_eq!(display.hdr, host["hdr"]);
        assert_eq!(display.active, host["active"]);
    }

    let (ack, bytes) = payload(&file, "probe_ack");
    let parsed = ProbeAck::parse(&bytes).expect("probe ack");
    assert_eq!(u64::from(parsed.id), number(&ack["id"]));
    assert_eq!(u64::from(parsed.frame), number(&ack["frame"]));
    assert_eq!(
        u64::from(parsed.input_to_capture_us),
        number(&ack["input_to_capture_us"])
    );
    assert_eq!(
        u64::from(parsed.capture_to_send_us),
        number(&ack["capture_to_send_us"])
    );
}

/// The host splits a transfer the way this client does, and each side reassembles the other's.
#[test]
fn chunks_have_the_hosts_layout() {
    let chunks = contract()["payloads"]["chunks"].clone();
    let whole: Vec<u8> = (0..1300u32).map(|i| (i % 251) as u8).collect();
    let mut at = 0;
    let mut hosts = Vec::new();
    for part in chunks["parts"].as_array().unwrap() {
        let mut bytes = unhex(part["header"].as_str().unwrap());
        let len = number(&part["bytes"]) as usize;
        bytes.extend(&whole[at..at + len]);
        at += len;
        hosts.push(bytes);
    }
    assert_eq!(at, whole.len());
    assert_eq!(Chunker::default().split(&whole), hosts);
    let mut assembler = Assembler::new();
    assert_eq!(
        hosts.iter().find_map(|part| assembler.push(part)),
        Some(whole)
    );
}

#[test]
fn the_clients_payloads_are_what_the_host_reads() {
    let file = contract();

    let (report, bytes) = payload(&file, "network_report");
    let decode_p95_us = report["decode_p95_us"].as_u64().map(|v| v as u32);
    let encoded = NetworkReport {
        interval_ms: number(&report["interval_ms"]) as u16,
        expected: number(&report["expected"]) as u32,
        lost: number(&report["lost"]) as u32,
        fec_recovered: number(&report["fec_recovered"]) as u16,
        dropped: number(&report["dropped"]) as u16,
        rtt_us: number(&report["rtt_us"]) as u32,
        jitter_us: number(&report["jitter_us"]) as u32,
        queue_drops: number(&report["queue_drops"]) as u16,
        decoder: Some(DecoderInterval {
            decoded: number(&report["decoded"]) as u16,
            dropped: number(&report["decoder_dropped"]) as u16,
            decode_p95_us,
        }),
    }
    .encode();
    assert_eq!(encoded, bytes);

    let (select, bytes) = payload(&file, "select_display");
    assert_eq!(select_display_payload(number(&select["id"]) as u32), bytes);
    let (mode, bytes) = payload(&file, "cursor_mode");
    assert_eq!(
        cursor_mode_payload(mode["client_draws"].as_bool().unwrap()),
        bytes
    );
}
