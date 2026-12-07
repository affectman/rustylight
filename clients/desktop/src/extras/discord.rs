use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    future::{Future, poll_fn},
    pin::{Pin, pin},
    sync::mpsc,
    task::Poll,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::oneshot,
    time::timeout,
};

const HANDSHAKE: u32 = 0;
const FRAME: u32 = 1;
const CLOSE: u32 = 2;
const PING: u32 = 3;
const PONG: u32 = 4;
const MAX_FRAME: usize = 64 * 1024;
const SETUP_TIMEOUT: Duration = Duration::from_secs(2);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(200);

pub fn application_id() -> Option<String> {
    std::env::var("RUSTYLIGHT_DISCORD_APP_ID")
        .ok()
        .or_else(|| option_env!("RUSTYLIGHT_DISCORD_APP_ID").map(str::to_owned))
        .filter(|id| valid_application_id(id))
}

fn valid_application_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('0')
        && id.bytes().all(|byte| byte.is_ascii_digit())
        && id.parse::<u64>().is_ok()
}

fn opted_in(enabled: bool, application_id: Option<&str>) -> bool {
    enabled && application_id.is_some_and(valid_application_id)
}

pub struct Presence {
    stop: Option<oneshot::Sender<()>>,
    closed: mpsc::Receiver<()>,
}

impl Presence {
    pub fn start(enabled: bool) -> Option<Self> {
        if !enabled {
            return None;
        }
        let app_id = application_id();
        if !opted_in(enabled, app_id.as_deref()) {
            return None;
        }
        let app_id = app_id?;
        let (stop, cancel) = oneshot::channel();
        let (closed, closed_receiver) = mpsc::channel();
        match std::thread::Builder::new()
            .name("discord-presence".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_io()
                    .enable_time()
                    .build()
                    .map_err(anyhow::Error::from)
                    .and_then(|runtime| {
                        runtime.block_on(async {
                            if let Some(pipe) = connect_local().await {
                                run(pipe, &app_id, cancel).await?;
                            }
                            Ok(())
                        })
                    });
                if let Err(error) = result {
                    eprintln!("Discord Presence unavailable: {error:#}");
                }
                let _ = closed.send(());
            }) {
            Ok(_) => Some(Self {
                stop: Some(stop),
                closed: closed_receiver,
            }),
            Err(error) => {
                eprintln!("Discord Presence unavailable: {error}");
                None
            }
        }
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
            let _ = self.closed.recv_timeout(SHUTDOWN_TIMEOUT);
        }
    }
}

#[cfg(windows)]
async fn connect_local() -> Option<tokio::net::windows::named_pipe::NamedPipeClient> {
    use tokio::net::windows::named_pipe::ClientOptions;
    (0..10).find_map(|index| {
        ClientOptions::new()
            .open(format!(r"\\.\pipe\discord-ipc-{index}"))
            .ok()
    })
}

#[cfg(target_os = "macos")]
async fn connect_local() -> Option<tokio::net::UnixStream> {
    use std::path::PathBuf;
    let mut directories = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .filter(|directory| directory.is_absolute())
        .collect::<Vec<_>>();
    directories.push(PathBuf::from("/tmp"));
    directories.dedup();
    for directory in directories {
        for index in 0..10 {
            let path = directory.join(format!("discord-ipc-{index}"));
            if let Ok(Ok(pipe)) = timeout(
                Duration::from_millis(50),
                tokio::net::UnixStream::connect(path),
            )
            .await
            {
                return Some(pipe);
            }
        }
    }
    None
}

async fn run(
    mut pipe: impl AsyncRead + AsyncWrite + Unpin,
    application_id: &str,
    mut cancel: oneshot::Receiver<()>,
) -> Result<()> {
    let ready = until_cancelled(
        timeout(SETUP_TIMEOUT, handshake(&mut pipe, application_id)),
        &mut cancel,
    )
    .await;
    let Some(ready) = ready else { return Ok(()) };
    ready.context("Discord did not send READY in time.")??;

    let activity = activity_request(true);
    let set = until_cancelled(
        timeout(SETUP_TIMEOUT, write_json(&mut pipe, FRAME, &activity)),
        &mut cancel,
    )
    .await;
    let Some(set) = set else { return Ok(()) };
    set.context("Discord did not accept the activity request in time.")??;

    while let Some(frame) = until_cancelled(read_frame(&mut pipe), &mut cancel).await {
        let (opcode, data) = frame?;
        match opcode {
            CLOSE => return Ok(()),
            PING => {
                let pong = until_cancelled(
                    timeout(SETUP_TIMEOUT, write_frame(&mut pipe, PONG, &data)),
                    &mut cancel,
                )
                .await;
                if let Some(pong) = pong {
                    pong.context("Discord did not accept the ping reply in time.")??;
                } else {
                    break;
                }
            }
            FRAME => {
                let event: Value = serde_json::from_slice(&data)?;
                ensure!(event["evt"] != "ERROR", "Discord rejected the activity.");
            }
            _ => {}
        }
    }
    timeout(
        SHUTDOWN_TIMEOUT,
        write_json(&mut pipe, FRAME, &activity_request(false)),
    )
    .await
    .context("Discord did not clear the activity in time.")?
}

async fn until_cancelled<F: Future>(
    work: F,
    cancel: &mut oneshot::Receiver<()>,
) -> Option<F::Output> {
    let mut work = pin!(work);
    poll_fn(|context| {
        if Pin::new(&mut *cancel).poll(context).is_ready() {
            Poll::Ready(None)
        } else {
            work.as_mut().poll(context).map(Some)
        }
    })
    .await
}

async fn handshake(
    pipe: &mut (impl AsyncRead + AsyncWrite + Unpin),
    application_id: &str,
) -> Result<()> {
    write_json(
        pipe,
        HANDSHAKE,
        &json!({"v": 1, "client_id": application_id}),
    )
    .await?;
    let (opcode, data) = read_frame(pipe).await?;
    ensure!(opcode == FRAME, "Unexpected Discord handshake reply.");
    let event: Value = serde_json::from_slice(&data)?;
    ensure!(
        event["cmd"] == "DISPATCH" && event["evt"] == "READY",
        "Discord did not accept the application ID."
    );
    Ok(())
}

fn activity_request(present: bool) -> Value {
    let activity = present.then(|| json!({"details": "Streaming with Rustylight"}));
    json!({
        "cmd": "SET_ACTIVITY",
        "args": { "pid": std::process::id(), "activity": activity },
        "nonce": if present { "rustylight-start" } else { "rustylight-stop" }
    })
}

async fn write_json(pipe: &mut (impl AsyncWrite + Unpin), opcode: u32, data: &Value) -> Result<()> {
    write_frame(pipe, opcode, &serde_json::to_vec(data)?).await
}

async fn write_frame(pipe: &mut (impl AsyncWrite + Unpin), opcode: u32, data: &[u8]) -> Result<()> {
    ensure!(
        data.len() <= MAX_FRAME,
        "Discord frame exceeds the size limit."
    );
    let mut frame = Vec::with_capacity(8 + data.len());
    frame.extend(opcode.to_le_bytes());
    frame.extend((data.len() as u32).to_le_bytes());
    frame.extend(data);
    pipe.write_all(&frame).await?;
    pipe.flush().await?;
    Ok(())
}

async fn read_frame(pipe: &mut (impl AsyncRead + Unpin)) -> Result<(u32, Vec<u8>)> {
    let opcode = pipe.read_u32_le().await?;
    let length = pipe.read_u32_le().await? as usize;
    ensure!(length <= MAX_FRAME, "Discord frame exceeds the size limit.");
    let mut data = vec![0; length];
    pipe.read_exact(&mut data).await?;
    Ok((opcode, data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[test]
    fn genuine_ipc_sequence_sets_and_clears_activity_on_local_mock() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (client, mut local) = duplex(4096);
            let (stop_send, stop) = oneshot::channel();
            let discord = tokio::spawn(async move {
                let (opcode, data) = read_frame(&mut local).await.unwrap();
                assert_eq!(opcode, 0);
                assert_eq!(
                    serde_json::from_slice::<Value>(&data).unwrap(),
                    json!({"v":1,"client_id":"123"})
                );
                write_json(&mut local, 1, &json!({"cmd":"DISPATCH","evt":"READY"}))
                    .await
                    .unwrap();

                let (opcode, data) = read_frame(&mut local).await.unwrap();
                assert_eq!(opcode, 1);
                let activity = serde_json::from_slice::<Value>(&data).unwrap();
                assert_eq!(activity["cmd"], "SET_ACTIVITY");
                assert_eq!(
                    activity["args"]["activity"]["details"],
                    "Streaming with Rustylight"
                );
                assert!(activity["args"]["activity"].get("host").is_none());

                write_frame(&mut local, 3, b"ping").await.unwrap();
                assert_eq!(read_frame(&mut local).await.unwrap(), (4, b"ping".to_vec()));
                stop_send.send(()).unwrap();
                let (opcode, data) = read_frame(&mut local).await.unwrap();
                assert_eq!(opcode, 1);
                let clear = serde_json::from_slice::<Value>(&data).unwrap();
                assert_eq!(clear["cmd"], "SET_ACTIVITY");
                assert!(clear["args"].get("activity").unwrap().is_null());
            });
            timeout(Duration::from_secs(2), run(client, "123", stop))
                .await
                .unwrap()
                .unwrap();
            discord.await.unwrap();
        });
    }

    #[test]
    fn unchecked_preference_or_invalid_application_id_means_no_presence() {
        assert!(Presence::start(false).is_none());
        assert!(!opted_in(false, Some("123")));
        assert!(!opted_in(true, Some("abc")));
        assert!(!opted_in(true, None));
        assert!(opted_in(true, Some("123")));
    }

    #[test]
    fn invalid_ipc_frame_length_is_rejected_before_payload_read() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (mut incoming, mut client) = duplex(32);
            incoming.write_u32_le(FRAME).await.unwrap();
            incoming.write_u32_le((MAX_FRAME + 1) as u32).await.unwrap();
            drop(incoming);
            let error = read_frame(&mut client).await.unwrap_err().to_string();
            assert!(error.contains("size limit"));
        });
    }

    #[cfg(windows)]
    #[test]
    fn handshake_over_windows_named_pipe_stays_within_the_explicit_mock() {
        use tokio::net::windows::named_pipe::{ClientOptions, ServerOptions};
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let path = format!(
                r"\\.\pipe\rustylight-presence-test-{}-{}",
                std::process::id(),
                rand::random::<u64>()
            );
            let mut listener = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&path)
                .unwrap();
            let mut client = ClientOptions::new().open(&path).unwrap();
            let mock = tokio::spawn(async move {
                listener.connect().await.unwrap();
                let (opcode, packet) = read_frame(&mut listener).await.unwrap();
                assert_eq!(opcode, HANDSHAKE);
                assert_eq!(
                    serde_json::from_slice::<Value>(&packet).unwrap()["client_id"],
                    "421"
                );
                write_json(
                    &mut listener,
                    FRAME,
                    &json!({"cmd":"DISPATCH","evt":"READY"}),
                )
                .await
                .unwrap();
            });
            timeout(Duration::from_secs(1), handshake(&mut client, "421"))
                .await
                .unwrap()
                .unwrap();
            mock.await.unwrap();
        });
    }
}
