use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, OnceLock};

use rustylight_host::{Address, Host, Identity};

fn identity() -> Identity {
    static ID: OnceLock<Identity> = OnceLock::new();
    ID.get_or_init(|| Identity::generate().unwrap()).clone()
}

/// A loopback listener on a port `Address` takes as a base port. Near the top of its ephemeral
/// range the system hands out ports above that range, several in a row.
fn listener(ip: &str) -> TcpListener {
    for _ in 0..100 {
        let listener = TcpListener::bind((ip, 0)).unwrap();
        if Address::BASE_PORTS.contains(&listener.local_addr().unwrap().port()) {
            return listener;
        }
    }
    panic!("no free loopback port in the base range");
}

#[test]
fn address_accepts_lan_and_custom_vpn_port() {
    assert_eq!(
        "10.0.0.12".parse::<Address>().unwrap().to_string(),
        "10.0.0.12:47989"
    );
    assert_eq!(
        "work.local:48101".parse::<Address>().unwrap().to_string(),
        "work.local:48101"
    );
    for s in [
        "",
        "http://pc",
        "pc:0",
        "pc:65535",
        "guest@pc",
        "pc/launch",
        "a\r\nX: 1",
    ] {
        assert!(s.parse::<Address>().is_err(), "{s:?}");
    }
}

#[test]
fn http_info_decodes_server_capabilities_and_xml() {
    let listener = listener("127.0.0.1");
    let address = listener.local_addr().unwrap().to_string().parse().unwrap();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut buffer = [0; 2048];
        let n = socket.read(&mut buffer).unwrap();
        assert!(
            std::str::from_utf8(&buffer[..n])
                .unwrap()
                .starts_with("GET /serverinfo?")
        );
        let xml = r#"<root status_code="200"><hostname>Игры &amp; работа</hostname><uniqueid>test-host</uniqueid><ServerCodecModeSupport>257</ServerCodecModeSupport><MaxLumaPixelsHEVC>8294400</MaxLumaPixelsHEVC><state>RUSTYSHINE_SERVER_BUSY</state><currentgame>3</currentgame><PairStatus>0</PairStatus></root>"#;
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{xml}",
            xml.len()
        )
        .unwrap();
    });
    let client = Host::new(address, identity(), None).unwrap();
    let info = client.info().unwrap();
    assert_eq!(info.name, "Игры & работа");
    assert_eq!(info.id, "test-host");
    assert!(info.hevc && info.busy);
    server.join().unwrap();
}

#[test]
fn private_operations_require_trust_before_any_network_io() {
    let client = Host::new("127.0.0.1:40001".parse().unwrap(), identity(), None).unwrap();
    for err in [
        client.apps().map(|_| ()),
        client.start(1, false, 1920, 1080, 60).map(|_| ()),
        client.cancel(),
    ] {
        assert_eq!(err.unwrap_err().to_string(), "Pair this host first");
    }
}

#[test]
fn persisted_identity_can_present_same_certificate() {
    let source = Arc::new(identity());
    let encoded = serde_json::to_vec(source.as_ref()).unwrap();
    let restored: Identity = serde_json::from_slice(&encoded).unwrap();
    let host = Host::new("localhost".parse().unwrap(), restored, None).unwrap();
    assert!(host.pair("123").is_err());
}

#[test]
fn ipv6_host_is_bracketed_on_wire_and_connects() {
    let listener = listener("::1");
    let address: Address = listener.local_addr().unwrap().to_string().parse().unwrap();
    assert_eq!(
        "2001:db8::26".parse::<Address>().unwrap().to_string(),
        "[2001:db8::26]:47989"
    );
    assert!("[::1]:bad".parse::<Address>().is_err());
    let expected = format!("Host: {address}\r\n");
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut buffer = [0; 2048];
        let size = socket.read(&mut buffer).unwrap();
        assert!(
            std::str::from_utf8(&buffer[..size])
                .unwrap()
                .contains(&expected)
        );
        let xml = r#"<root status_code="200"><hostname>V6</hostname><uniqueid>test-host</uniqueid><ServerCodecModeSupport>1</ServerCodecModeSupport><MaxLumaPixelsHEVC>0</MaxLumaPixelsHEVC><state>SUNSHINE_SERVER_FREE</state><currentgame>0</currentgame><PairStatus>0</PairStatus></root>"#;
        write!(socket, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{xml}").unwrap();
    });
    let host = Host::new(address, identity(), None).unwrap();
    assert_eq!(host.info().unwrap().name, "V6");
    server.join().unwrap();
}
