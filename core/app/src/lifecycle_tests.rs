//! The session lifecycle against a fake GameStream host: plain HTTP and the pinned HTTPS port on
//! loopback, answering each route from a script and recording what the client asked. The host is
//! paired by placing its certificate in the client's state, as a finished pairing leaves it.
//! Streams themselves (RTSP, ENet, RTP) are covered by the interop tests with Rustyshine.
use super::*;
use crate::state::Trusted;
use anyhow::Result;
use rustylight_host::HostError;
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
};

/// A reply of the fake host: the root's `status_code`, its `status_message` and the inner XML.
struct Answer {
    status: u16,
    message: Option<&'static str>,
    inner: String,
}

fn ok(inner: impl Into<String>) -> Option<Answer> {
    Some(Answer {
        status: 200,
        message: None,
        inner: inner.into(),
    })
}

fn failed(status: u16, message: Option<&'static str>) -> Option<Answer> {
    Some(Answer {
        status,
        message,
        inner: String::new(),
    })
}

/// Answers a route (`"https /launch"`) with its query; `None` falls back to the defaults.
type Script = Arc<dyn Fn(&str, &BTreeMap<String, String>) -> Option<Answer> + Send + Sync>;

struct FakeHost {
    address: String,
    requests: Arc<Mutex<Vec<String>>>,
    cert: Vec<u8>,
}

impl FakeHost {
    fn routes(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    fn asked(&self, route: &str) -> bool {
        self.routes().iter().any(|asked| asked == route)
    }
}

fn respond(
    mut stream: impl std::io::Read + Write,
    secure: bool,
    script: &Script,
    defaults: &(dyn Fn(&str) -> Answer + Send + Sync),
    requests: &Mutex<Vec<String>>,
) {
    let mut reader = BufReader::new(&mut stream);
    let mut first = String::new();
    if reader.read_line(&mut first).unwrap_or(0) == 0 {
        return;
    }
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
    }
    drop(reader);
    let target = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let (route, query) = target.split_once('?').unwrap_or((&target, ""));
    let params: BTreeMap<String, String> = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
    let route = format!("{} {route}", if secure { "https" } else { "http" });
    requests.lock().unwrap().push(route.clone());
    let answer = script(&route, &params).unwrap_or_else(|| defaults(&route));
    let message = answer
        .message
        .map(|message| format!(r#" status_message="{message}""#))
        .unwrap_or_default();
    let body = format!(
        r#"<root status_code="{}"{message}>{}</root>"#,
        answer.status, answer.inner
    );
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.flush();
}

/// Binds the HTTP port and the HTTPS port five below it, as GameStream numbers them.
fn listeners() -> (TcpListener, TcpListener) {
    for _ in 0..50 {
        let http = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = http.local_addr().unwrap().port();
        // Near the top of its ephemeral range the system hands out ports above the base range.
        if rustylight_host::Address::BASE_PORTS.contains(&port)
            && let Ok(https) = TcpListener::bind(("127.0.0.1", port - 5))
        {
            return (http, https);
        }
    }
    panic!("no free pair of loopback ports");
}

/// A host busy with `game` (0 = idle) that offers Rustyshine `extensions`; `script` answers
/// the routes a test is about, the rest get serverinfo and the app list.
fn host(
    game: i32,
    extensions: u32,
    script: impl Fn(&str, &BTreeMap<String, String>) -> Option<Answer> + Send + Sync + 'static,
) -> FakeHost {
    let script: Script = Arc::new(script);
    let defaults: Arc<dyn Fn(&str) -> Answer + Send + Sync> = Arc::new(move |route: &str| {
        let info = |paired: bool| {
            format!(
                "<hostname>Fake PC</hostname><uniqueid>fake-host-id</uniqueid>\
                 <ServerCodecModeSupport>257</ServerCodecModeSupport>\
                 <MaxLumaPixelsHEVC>8294400</MaxLumaPixelsHEVC>\
                 <state>RUSTYSHINE_SERVER_{}</state><currentgame>{game}</currentgame>\
                 <PairStatus>{}</PairStatus><RustyshineExtensions>{extensions}</RustyshineExtensions>",
                if game != 0 { "BUSY" } else { "FREE" },
                u8::from(paired)
            )
        };
        let inner = match route {
            "http /serverinfo" => info(false),
            "https /serverinfo" => info(true),
            "https /applist" => "<App><AppTitle>Desktop</AppTitle><ID>5</ID></App>\
                                 <App><AppTitle>Game</AppTitle><ID>7</ID></App>"
                .into(),
            _ => {
                return Answer {
                    status: 404,
                    message: Some("unknown route"),
                    inner: String::new(),
                };
            }
        };
        Answer {
            status: 200,
            message: None,
            inner,
        }
    });
    let (http, https) = listeners();
    let address = http.local_addr().unwrap().to_string();
    let certified = rcgen::generate_simple_self_signed(vec!["fake-host".into()]).unwrap();
    let cert = certified.cert.der().to_vec();
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(certified.signing_key.serialize_der().into());
    let config = Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone().into()], key)
        .unwrap(),
    );
    let requests = Arc::new(Mutex::new(Vec::new()));
    {
        let (script, defaults, requests) = (script.clone(), defaults.clone(), requests.clone());
        std::thread::spawn(move || {
            for stream in http.incoming().flatten() {
                respond(stream, false, &script, defaults.as_ref(), &requests);
            }
        });
    }
    {
        let requests = requests.clone();
        std::thread::spawn(move || {
            for mut stream in https.incoming().flatten() {
                let Ok(connection) = rustls::ServerConnection::new(config.clone()) else {
                    continue;
                };
                let mut tls = rustls::StreamOwned::new(connection, &mut stream);
                respond(&mut tls, true, &script, defaults.as_ref(), &requests);
                tls.conn.send_close_notify();
                let _ = tls.flush();
            }
        });
    }
    FakeHost {
        address,
        requests,
        cert,
    }
}

/// A client that paired with `host` before: the host's certificate is pinned.
fn paired_client(host: &FakeHost) -> Client {
    let mut client = Client::new(None).unwrap();
    client.state.hosts.push(Trusted {
        id: "fake-host-id".into(),
        name: "Fake PC".into(),
        address: host.address.clone(),
        cert: host.cert.clone(),
        mac: None,
    });
    client.inspect(&host.address).unwrap();
    client
}

fn begin(client: &mut Client, begin: Begin, app: i32) -> Result<()> {
    client.begin(
        begin,
        app,
        Profile::default(),
        StreamOptions::default(),
        &|| true,
    )
}

/// A session URL nothing listens on: the HTTPS part of a start succeeds, the stream does not.
const DEAD_RTSP: &str = "<sessionUrl0>rtsp://127.0.0.1:9</sessionUrl0>";

#[test]
fn a_paired_host_is_trusted_over_its_pinned_certificate() {
    let host = host(0, 0, |_, _| None);
    let client = paired_client(&host);
    assert!(client.selected().unwrap().info.paired);
    assert_eq!(client.apps().unwrap().len(), 2);
    assert_eq!(host.routes(), ["https /serverinfo", "https /applist"]);
}

#[test]
fn a_revoked_client_sees_the_host_unpaired_over_plain_http() {
    let host = host(0, 0, |route, _| {
        (route == "https /serverinfo")
            .then(|| failed(401, None))
            .flatten()
    });
    let mut client = Client::new(None).unwrap();
    client.state.hosts.push(Trusted {
        id: "fake-host-id".into(),
        name: "Fake PC".into(),
        address: host.address.clone(),
        cert: host.cert.clone(),
        mac: None,
    });
    let info = client.inspect(&host.address).unwrap();
    assert!(
        !info.paired,
        "pairing can start again without forgetting the host"
    );
    assert_eq!(host.routes(), ["https /serverinfo", "http /serverinfo"]);
}

#[test]
fn a_launch_names_the_app_and_mode_and_never_resumes() {
    let host = host(0, 0, |route, params| {
        (route == "https /launch")
            .then(|| {
                assert_eq!(params["appid"], "7");
                assert_eq!(params["mode"], "1920x1080x60");
                // Stereo: mask 0x3 above the channel count.
                assert_eq!(params["surroundAudioInfo"], "196610");
                ok(format!("<gamesession>1</gamesession>{DEAD_RTSP}"))
            })
            .flatten()
    });
    let mut client = paired_client(&host);
    // The fake has no RTSP: the HTTPS part goes through, the stream fails.
    assert!(begin(&mut client, Begin::Launch, 7).is_err());
    assert!(host.asked("https /launch") && !host.asked("https /resume"));
}

#[test]
fn switching_closes_the_expected_app_before_launching_the_new_one() {
    let host = host(5, 0, |route, _| match route {
        "https /cancel" => ok("<cancel>1</cancel>"),
        "https /launch" => ok(format!("<gamesession>1</gamesession>{DEAD_RTSP}")),
        _ => None,
    });
    let mut client = paired_client(&host);
    assert!(begin(&mut client, Begin::Switch(5), 7).is_err());
    let routes = host.routes();
    let cancel = routes.iter().position(|r| r == "https /cancel");
    let launch = routes.iter().position(|r| r == "https /launch");
    assert!(cancel.is_some() && cancel < launch, "{routes:?}");
}

#[test]
fn switching_refuses_when_another_app_runs_by_now() {
    // The user confirmed closing app 5, but the host runs app 7 by now: nothing is closed
    // and nothing is started.
    let host = host(7, 0, |_, _| None);
    let mut client = paired_client(&host);
    let error = begin(&mut client, Begin::Switch(5), 5).unwrap_err();
    assert!(
        format!("{error:#}").contains("Сеанс изменился"),
        "{error:#}"
    );
    assert!(!host.asked("https /cancel") && !host.asked("https /launch"));
}

#[test]
fn an_expired_resume_is_final_and_says_so() {
    let host = host(0, 0, |route, _| {
        (route == "https /resume")
            .then(|| failed(503, Some("No running app to resume")))
            .flatten()
    });
    let mut client = paired_client(&host);
    let error = begin(&mut client, Begin::Resume, 5).unwrap_err();
    assert!(
        matches!(error.downcast_ref::<HostError>(), Some(HostError::Expired)),
        "{error:#}"
    );
    assert!(
        terminal_resume_error(&error),
        "the recovery window stops trying"
    );
    assert!(
        user_error(&error).contains("истёк"),
        "{}",
        user_error(&error)
    );
}

#[test]
fn a_busy_or_revoked_launch_maps_to_its_message() {
    for (status, message) in [(599, "занят"), (401, "отозван")] {
        let host = host(0, 0, move |route, _| {
            (route == "https /launch")
                .then(|| failed(status, None))
                .flatten()
        });
        let mut client = paired_client(&host);
        let error = begin(&mut client, Begin::Launch, 7).unwrap_err();
        let kind = error.downcast_ref::<HostError>();
        assert!(
            if status == 599 {
                matches!(kind, Some(HostError::Busy))
            } else {
                matches!(kind, Some(HostError::Revoked))
            },
            "{error:#}"
        );
        assert!(
            user_error(&error).contains(message),
            "{}",
            user_error(&error)
        );
        assert!(terminal_resume_error(&error));
    }
}

#[test]
fn an_unknown_host_error_shows_the_hosts_own_words() {
    let host = host(0, 0, |route, _| {
        (route == "https /launch")
            .then(|| failed(500, Some("Encoder is warming up")))
            .flatten()
    });
    let mut client = paired_client(&host);
    let error = begin(&mut client, Begin::Launch, 7).unwrap_err();
    assert!(
        format!("{error:#}").contains("Encoder is warming up"),
        "{error:#}"
    );
}

#[test]
fn a_takeover_needs_the_host_extension_and_resumes_with_the_flag() {
    let plain = host(7, 0, |_, _| None);
    let mut client = paired_client(&plain);
    let refused = begin(&mut client, Begin::TakeOver, 7).unwrap_err();
    assert!(
        format!("{refused:#}").contains("переносить сеанс"),
        "{refused:#}"
    );
    assert!(!plain.asked("https /resume"));

    let rustyshine = host(7, extensions::SESSION_TAKEOVER, |route, params| {
        (route == "https /resume")
            .then(|| {
                assert_eq!(params.get("rsTakeover").map(String::as_str), Some("1"));
                ok(format!("<resume>1</resume>{DEAD_RTSP}"))
            })
            .flatten()
    });
    let mut client = paired_client(&rustyshine);
    assert!(begin(&mut client, Begin::TakeOver, 7).is_err());
    assert!(rustyshine.asked("https /resume"));
}

#[test]
fn a_prepared_start_runs_elsewhere_and_returns_the_client_with_what_it_stored() {
    // The host runs app 5; the start closes it and launches app 7, whose stream cannot connect.
    let host = host(5, 0, |route, _| match route {
        "https /cancel" => ok("<cancel>1</cancel>"),
        "https /launch" => ok(format!("<gamesession>1</gamesession>{DEAD_RTSP}")),
        _ => None,
    });
    let client = paired_client(&host);
    let start = client
        .prepare_begin(
            Begin::Switch(5),
            7,
            Profile::default(),
            StreamOptions::default(),
            || true,
        )
        .unwrap();
    let (started, outcome) = std::thread::spawn(start).join().unwrap();
    assert!(outcome.is_err());
    assert!(host.asked("https /cancel") && host.asked("https /launch"));
    // The failed start still recorded the launch; the client it was prepared from did not change.
    assert_eq!(started.last().map(|(_, app, _)| app), Some(7));
    assert_eq!(client.last(), None);
}

#[test]
fn a_launch_given_up_before_it_starts_sends_nothing() {
    let host = host(0, 0, |_, _| None);
    let mut client = paired_client(&host);
    let error = client
        .begin(
            Begin::Launch,
            7,
            Profile::default(),
            StreamOptions::default(),
            &|| false,
        )
        .unwrap_err();
    assert!(format!("{error:#}").contains("Запуск отменён"), "{error:#}");
    assert!(!host.asked("https /launch"));
}

#[test]
fn quitting_the_host_app_needs_its_confirmation() {
    let refused = host(5, 0, |route, _| {
        (route == "https /cancel")
            .then(|| ok("<cancel>0</cancel>"))
            .flatten()
    });
    let mut client = paired_client(&refused);
    assert!(client.cancel().is_err());
    let confirmed = host(5, 0, |route, _| {
        (route == "https /cancel")
            .then(|| ok("<cancel>1</cancel>"))
            .flatten()
    });
    let mut client = paired_client(&confirmed);
    client.cancel().unwrap();
    assert!(confirmed.asked("https /cancel"));
}

#[test]
fn ending_the_session_app_accepts_one_that_already_closed() {
    let cancel = |route: &str, _: &BTreeMap<String, String>| {
        (route == "https /cancel")
            .then(|| ok("<cancel>1</cancel>"))
            .flatten()
    };
    // The app closed itself (or never started): nothing to end, and nothing left to resume.
    let idle = host(0, 0, cancel);
    let mut client = paired_client(&idle);
    let address = client.selected().unwrap().address.to_string();
    client.state.last = Some((address, 7, Profile::default()));
    assert!(!client.end_session_app(7).unwrap());
    assert!(!idle.asked("https /cancel"));
    assert!(client.last().is_none());
    // Ending an app from the launcher still says that it is gone.
    assert!(client.cancel_expected(7).is_err());
    // Still running: the host ends it.
    let busy = host(7, 0, cancel);
    let mut client = paired_client(&busy);
    assert!(client.end_session_app(7).unwrap());
    assert!(busy.asked("https /cancel"));
    // Another app runs by now: it is left alone and reported.
    let other = host(5, 0, cancel);
    let mut client = paired_client(&other);
    assert!(client.end_session_app(7).is_err());
    assert!(!other.asked("https /cancel"));
}
