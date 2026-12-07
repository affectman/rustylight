//! Hooks for the Rustyshine lab and the benchmarks: a scripted user and the received video kept
//! for `frame_check.py`. They exist only in sessions that end by themselves
//! (`RUSTYLIGHT_STREAM_SECONDS`), so no user session ever reads these variables.
//!
//! - `RUSTYLIGHT_TEST_INPUT=<file>` plays a script of keys and mouse events through the same
//!   path as SDL's events: [`Controls`](crate::input::controls::Controls), the keyboard map and
//!   the pointer modes. The window counts as focused for the whole session and never grabs the
//!   pointer or the keyboard of the machine it runs on.
//! - `RUSTYLIGHT_TEST_RECORD=<file>` writes every access unit as it reaches the decoder, with its
//!   arrival time and the script's marks, in the format of the lab's `labclient`: a JSON report
//!   and `<file>.video`.
//!
//! The script has one command per line; `#` starts a comment:
//!
//! ```text
//! frames 30          wait until 30 frames have arrived
//! wait 800           wait 800 ms
//! pointer desktop    the pointer mode: desktop (absolute) or game (relative)
//! move 640 360       the pointer to this point of the stream's picture
//! click left 400 180 a click there (left, right or middle); without a point, where it is
//! wheel 1            one notch up; negative numbers scroll down
//! key Space          press and release a key by its SDL scancode name
//! down Left Shift    hold a key by its SDL name; `up Left Shift` releases it
//! mark               note the time, for the press that follows
//! end                leave the session
//! ```
use anyhow::{Context, Result, bail, ensure};
use rustylight_app::{Profile, VideoCodec};
use sdl2::{
    event::Event,
    keyboard::{Keycode, Mod, Scancode},
    mouse::{MouseButton, MouseState, MouseWheelDirection},
    video::Window,
};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub(super) const INPUT_ENV: &str = "RUSTYLIGHT_TEST_INPUT";
pub(super) const RECORD_ENV: &str = "RUSTYLIGHT_TEST_RECORD";

/// The pointer modes a script may switch to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PointerMode {
    Desktop,
    Game,
}

#[derive(Clone, Debug, PartialEq)]
enum Command {
    Frames(u64),
    Wait(Duration),
    Pointer(PointerMode),
    Move(i32, i32),
    Click(MouseButton, Option<(i32, i32)>),
    Wheel(i32),
    Key(Scancode),
    Down(Scancode),
    Up(Scancode),
    Mark,
    End,
}

/// What the session does with a step of the script.
#[derive(Debug)]
pub(super) enum Action {
    /// An event for the session's dispatch, as if SDL had read it.
    Event(Event),
    Pointer(PointerMode),
    End,
}

/// A user played from a file.
pub(super) struct Script {
    commands: VecDeque<Command>,
    /// The end of the running `wait`.
    until: Option<Instant>,
    /// Where the pointer is, in window coordinates.
    pointer: (i32, i32),
    /// Modifiers held down, carried in every key event as SDL does: the player's own shortcuts
    /// (Ctrl+Shift+Alt+S for the metrics) are matched on them.
    held: Mod,
    recorder: Option<Arc<Recorder>>,
}

impl Script {
    fn parse(text: &str) -> Result<VecDeque<Command>> {
        let mut commands = VecDeque::new();
        for (number, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let words: Vec<&str> = line.split_whitespace().collect();
            let number = number + 1;
            let int = |at: usize| -> Result<i32> {
                words
                    .get(at)
                    .with_context(|| format!("line {number}: a number is missing"))?
                    .parse()
                    .with_context(|| format!("line {number}: not a number"))
            };
            // SDL's names may have spaces: "Left Shift".
            let key = || -> Result<Scancode> {
                let name = words[1..].join(" ");
                ensure!(!name.is_empty(), "line {number}: a key name is missing");
                Scancode::from_name(&name)
                    .with_context(|| format!("line {number}: unknown key {name}"))
            };
            commands.push_back(match words[0] {
                "frames" => Command::Frames(u64::try_from(int(1)?)?),
                "wait" => Command::Wait(Duration::from_millis(u64::try_from(int(1)?)?)),
                "pointer" => Command::Pointer(match words.get(1).copied() {
                    Some("desktop") => PointerMode::Desktop,
                    Some("game") => PointerMode::Game,
                    _ => bail!("line {number}: pointer desktop or pointer game"),
                }),
                "move" => Command::Move(int(1)?, int(2)?),
                "click" => {
                    let button = match words.get(1).copied() {
                        Some("left") => MouseButton::Left,
                        Some("right") => MouseButton::Right,
                        Some("middle") => MouseButton::Middle,
                        _ => bail!("line {number}: click left, right or middle"),
                    };
                    let at = (words.len() > 2).then(|| Ok::<_, anyhow::Error>((int(2)?, int(3)?)));
                    Command::Click(button, at.transpose()?)
                }
                "wheel" => Command::Wheel(int(1)?),
                "key" => Command::Key(key()?),
                "down" => Command::Down(key()?),
                "up" => Command::Up(key()?),
                "mark" => Command::Mark,
                "end" => Command::End,
                other => bail!("line {number}: unknown command {other}"),
            });
        }
        Ok(commands)
    }

    /// The steps due now: everything up to the next wait the session has to sit out. `frames`
    /// is how many frames arrived so far; `profile` gives the picture the points refer to.
    pub(super) fn due(
        &mut self,
        now: Instant,
        frames: u64,
        window: &Window,
        profile: &Profile,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        while let Some(command) = self.commands.front().cloned() {
            match command {
                Command::Frames(count) if frames < count => break,
                Command::Wait(time) => {
                    let until = *self.until.get_or_insert(now + time);
                    if now < until {
                        break;
                    }
                    self.until = None;
                }
                Command::Frames(_) => {}
                Command::Pointer(mode) => actions.push(Action::Pointer(mode)),
                Command::Move(x, y) => {
                    let to = to_window((x, y), window, profile);
                    actions.push(Action::Event(motion(window, self.pointer, to)));
                    self.pointer = to;
                }
                Command::Click(button, at) => {
                    if let Some(at) = at {
                        let to = to_window(at, window, profile);
                        actions.push(Action::Event(motion(window, self.pointer, to)));
                        self.pointer = to;
                    }
                    for down in [true, false] {
                        actions.push(Action::Event(click(window, button, self.pointer, down)));
                    }
                }
                Command::Wheel(notches) => {
                    actions.push(Action::Event(wheel(window, notches, self.pointer)));
                }
                Command::Key(scancode) => {
                    for down in [true, false] {
                        actions.push(Action::Event(key(window, scancode, down, self.held)));
                    }
                }
                Command::Down(scancode) => {
                    self.held |= modifier(scancode);
                    actions.push(Action::Event(key(window, scancode, true, self.held)));
                }
                Command::Up(scancode) => {
                    self.held &= !modifier(scancode);
                    actions.push(Action::Event(key(window, scancode, false, self.held)));
                }
                Command::Mark => {
                    if let Some(recorder) = &self.recorder {
                        recorder.mark();
                    }
                }
                Command::End => {
                    actions.push(Action::End);
                    self.commands.clear();
                    break;
                }
            }
            self.commands.pop_front();
        }
        actions
    }
}

/// A point of the stream's picture in the window, which shows the picture scaled to its size.
fn to_window((x, y): (i32, i32), window: &Window, profile: &Profile) -> (i32, i32) {
    let (width, height) = window.size();
    let scale = |v: i32, to: u32, from: u32| {
        (f64::from(v) * f64::from(to) / f64::from(from.max(1))).round() as i32
    };
    (
        scale(x, width, profile.width),
        scale(y, height, profile.height),
    )
}

fn motion(window: &Window, from: (i32, i32), to: (i32, i32)) -> Event {
    Event::MouseMotion {
        timestamp: 0,
        window_id: window.id(),
        which: 0,
        mousestate: MouseState::from_sdl_state(0),
        x: to.0,
        y: to.1,
        xrel: to.0 - from.0,
        yrel: to.1 - from.1,
    }
}

fn click(window: &Window, mouse_btn: MouseButton, (x, y): (i32, i32), down: bool) -> Event {
    if down {
        Event::MouseButtonDown {
            timestamp: 0,
            window_id: window.id(),
            which: 0,
            mouse_btn,
            clicks: 1,
            x,
            y,
        }
    } else {
        Event::MouseButtonUp {
            timestamp: 0,
            window_id: window.id(),
            which: 0,
            mouse_btn,
            clicks: 1,
            x,
            y,
        }
    }
}

fn wheel(window: &Window, notches: i32, (mouse_x, mouse_y): (i32, i32)) -> Event {
    Event::MouseWheel {
        timestamp: 0,
        window_id: window.id(),
        which: 0,
        x: 0,
        y: notches,
        direction: MouseWheelDirection::Normal,
        precise_x: 0.0,
        precise_y: notches as f32,
        mouse_x,
        mouse_y,
    }
}

/// The modifier a key is, if it is one.
fn modifier(scancode: Scancode) -> Mod {
    match scancode {
        Scancode::LCtrl => Mod::LCTRLMOD,
        Scancode::RCtrl => Mod::RCTRLMOD,
        Scancode::LShift => Mod::LSHIFTMOD,
        Scancode::RShift => Mod::RSHIFTMOD,
        Scancode::LAlt => Mod::LALTMOD,
        Scancode::RAlt => Mod::RALTMOD,
        Scancode::LGui => Mod::LGUIMOD,
        Scancode::RGui => Mod::RGUIMOD,
        _ => Mod::NOMOD,
    }
}

fn key(window: &Window, scancode: Scancode, down: bool, keymod: Mod) -> Event {
    let keycode = Keycode::from_scancode(scancode);
    if down {
        Event::KeyDown {
            timestamp: 0,
            window_id: window.id(),
            keycode,
            scancode: Some(scancode),
            keymod,
            repeat: false,
        }
    } else {
        Event::KeyUp {
            timestamp: 0,
            window_id: window.id(),
            keycode,
            scancode: Some(scancode),
            keymod,
            repeat: false,
        }
    }
}

#[derive(Default)]
struct Recording {
    /// Arrival in ms since the session started, offset and length in `video`.
    index: Vec<(f64, usize, usize)>,
    video: Vec<u8>,
    marks: Vec<f64>,
}

/// The access units as they reached the decoder, on the clock the script's marks use.
pub(super) struct Recorder {
    path: PathBuf,
    origin: Instant,
    recording: Mutex<Recording>,
}

impl Recorder {
    fn now_ms(&self) -> f64 {
        self.origin.elapsed().as_secs_f64() * 1000.0
    }

    pub(super) fn video(&self, unit: &[u8]) {
        let at = self.now_ms();
        let mut recording = self.recording.lock().expect("recording poisoned");
        let offset = recording.video.len();
        recording.index.push((at, offset, unit.len()));
        recording.video.extend_from_slice(unit);
    }

    fn mark(&self) {
        let at = self.now_ms();
        self.recording
            .lock()
            .expect("recording poisoned")
            .marks
            .push(at);
    }

    /// Writes the report and the elementary stream next to it.
    pub(super) fn write(&self, codec: Option<VideoCodec>) -> Result<()> {
        let recording = self.recording.lock().expect("recording poisoned");
        let seconds = self.origin.elapsed().as_secs_f64();
        let mut stream = self.path.clone().into_os_string();
        stream.push(".video");
        std::fs::write(&stream, &recording.video)?;
        let report = serde_json::json!({
            "scenario": "viewer",
            "codec": match codec {
                Some(VideoCodec::Hevc) => "hevc",
                Some(VideoCodec::Av1) => "av1",
                _ => "h264",
            },
            "ok": true,
            "video_index": recording.index.iter().map(|&(at, offset, length)| serde_json::json!([at, offset, length])).collect::<Vec<_>>(),
            "marks": recording.marks,
            "video_frames": recording.index.len(),
            "video_fps": recording.index.len() as f64 / seconds.max(f64::EPSILON),
            "seconds": seconds,
        });
        std::fs::write(&self.path, serde_json::to_vec_pretty(&report)?)?;
        Ok(())
    }
}

/// The hooks a session was started with.
#[derive(Default)]
pub(super) struct Hooks {
    pub(super) script: Option<Script>,
    pub(super) recorder: Option<Arc<Recorder>>,
}

impl Hooks {
    /// Reads the variables; `testing` is whether the session ends by itself.
    pub(super) fn from_env(testing: bool) -> Result<Self> {
        if !testing {
            return Ok(Self::default());
        }
        let recorder = std::env::var_os(RECORD_ENV).map(|path| {
            Arc::new(Recorder {
                path: PathBuf::from(path),
                origin: Instant::now(),
                recording: Mutex::default(),
            })
        });
        let script = std::env::var_os(INPUT_ENV)
            .map(|path| -> Result<Script> {
                let path = Path::new(&path);
                let text = std::fs::read_to_string(path)
                    .with_context(|| format!("{INPUT_ENV}: {}", path.display()))?;
                let commands = Script::parse(&text)?;
                ensure!(!commands.is_empty(), "{INPUT_ENV}: the script is empty");
                Ok(Script {
                    commands,
                    until: None,
                    pointer: (0, 0),
                    held: Mod::NOMOD,
                    recorder: recorder.clone(),
                })
            })
            .transpose()?;
        Ok(Self { script, recorder })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_parse_every_command_and_reject_mistakes() {
        let commands = Script::parse(
            "# focus\nframes 30\nwait 800\npointer desktop\nmove 640 360\nclick left\n\
             click middle 400 180  # through the bars\nwheel -1\nmark\nkey Space\ndown Left Shift\n\
             up Left Shift\nend\n",
        )
        .unwrap();
        assert_eq!(
            Vec::from(commands),
            [
                Command::Frames(30),
                Command::Wait(Duration::from_millis(800)),
                Command::Pointer(PointerMode::Desktop),
                Command::Move(640, 360),
                Command::Click(MouseButton::Left, None),
                Command::Click(MouseButton::Middle, Some((400, 180))),
                Command::Wheel(-1),
                Command::Mark,
                Command::Key(Scancode::Space),
                Command::Down(Scancode::LShift),
                Command::Up(Scancode::LShift),
                Command::End,
            ]
        );
        for wrong in [
            "jump 3",
            "key Nothing",
            "wait soon",
            "click left 3",
            "pointer fast",
        ] {
            assert!(Script::parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_recording_has_labclients_format() {
        let dir = std::env::temp_dir().join(format!("rustylight-record-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("viewer.json");
        let recorder = Recorder {
            path: path.clone(),
            origin: Instant::now(),
            recording: Mutex::default(),
        };
        recorder.video(&[0, 0, 0, 1, 0x65]);
        recorder.mark();
        recorder.video(&[0, 0, 0, 1, 0x41, 7]);
        recorder.write(Some(VideoCodec::Hevc)).unwrap();
        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(report["codec"], "hevc");
        assert_eq!(report["video_index"][1][1], 5);
        assert_eq!(report["video_index"][1][2], 6);
        assert_eq!(report["marks"].as_array().unwrap().len(), 1);
        let mut stream = path.into_os_string();
        stream.push(".video");
        assert_eq!(std::fs::read(&stream).unwrap().len(), 11);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
