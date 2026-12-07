#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_overrides_only_requested_fields() {
        let args = [
            "stream",
            "127.0.0.1",
            "Desktop",
            "--width",
            "1920",
            "--fps",
            "60",
            "--codec",
            "h264",
        ]
        .map(str::to_owned);
        let command = parse(&args).unwrap();
        let Command::Stream { settings, .. } = command else {
            panic!("expected stream")
        };
        let (profile, _) = settings.apply(Profile::gaming());
        assert_eq!(
            (profile.width, profile.height, profile.fps),
            (1920, 1600, 60)
        );
        assert_eq!(profile.bitrate_kbps, Profile::gaming().bitrate_kbps);
        assert!(!profile.hevc);
    }

    #[test]
    fn csv_quotes_untrusted_names() {
        assert_eq!(
            csv_cell("Spel, \"Deluxe\"\n2026"),
            "\"Spel, \"\"Deluxe\"\"\n2026\""
        );
    }

    #[test]
    fn malformed_command_does_not_fall_back_to_launcher() {
        for args in [
            ["pair", "pc", "--pin", "a123"],
            ["stream", "pc", "1", "--bogus"],
        ] {
            assert!(parse(&args.map(str::to_owned)).is_err());
        }
    }
}
use crate::config::settings::{CodecPreference, DecoderMode, Display, Playback, Settings};
use crate::{config::store, player};
use anyhow::{Context, Result, bail, ensure};
use rustylight_app::{App, Profile};
use std::io::{self, Write};

const USAGE: &str = "Rustylight\n\
    rustylight list [host] [--csv]\n\
    rustylight pair <host> [--pin <4 digits>]\n\
    rustylight stream <host> <app id or name> [--resume] [--width <pixels>] [--height <pixels>] [--fps <hz>] [--bitrate <kbps>] [--codec <auto|h264|hevc|av1>]\n\
                      [--hdr] [--444] [--audio <2|6|8>] [--local-audio] [--decoder <auto|hardware|software>] [--window-mode <windowed|borderless|fullscreen>]\n\
                      (macOS: --window-mode space is the system's full screen, a Space of its own)\n\
    rustylight quit <host>\n";

pub fn run(args: &[String]) -> Result<()> {
    match parse(args)? {
        Command::Help => print!("{USAGE}"),
        Command::List { address, csv } => {
            let mut client = store::load()?;
            let (headers, rows) = if let Some(address) = address {
                client.inspect(&address)?;
                (
                    "id,title",
                    client
                        .apps()?
                        .into_iter()
                        .map(|app| (app.id.to_string(), app.title))
                        .collect(),
                )
            } else {
                ("name,address", client.saved())
            };
            if csv {
                println!("{headers}");
            }
            for (first, second) in rows {
                if csv {
                    println!("{},{}", csv_cell(&first), csv_cell(&second));
                } else {
                    println!("{}\t{}", terminal_text(&first), terminal_text(&second));
                }
            }
        }
        Command::Pair { address, pin } => {
            let _guard = store::launcher_lock()?;
            let mut client = store::load()?;
            if client.inspect(&address)?.paired {
                println!("Компьютер уже сопряжён");
                return Ok(());
            }
            store::save(&client)?;
            let pin = pin.unwrap_or_else(|| format!("{:04}", rand::random_range(0..10000)));
            println!("Введите PIN {pin} в панели хоста");
            io::stdout().flush()?;
            client.pair(&pin)?;
            store::save(&client)?;
            println!("Сопряжение завершено");
        }
        Command::Stream {
            address,
            app,
            settings,
        } => {
            let _guard = store::launcher_lock()?;
            let mut client = store::load()?;
            let info = client.inspect(&address)?;
            let app = find_app(&client.apps()?, &app)?;
            let (profile, resume) = settings.apply(client.profile());
            let playback = settings.playback(Settings::load()?.playback);
            player::run_with_playback(
                &info.address,
                app,
                if resume || info.current_game == app {
                    player::Start::Resume
                } else {
                    player::Start::Launch
                },
                profile,
                settings.codec,
                playback,
            )?;
        }
        Command::Quit(address) => {
            let guard = store::try_launcher_lock()?;
            let mut client = store::load()?;
            let info = client.inspect(&address)?;
            anyhow::ensure!(info.paired, "Требуется сопряжение с компьютером");
            if info.current_game != 0 {
                client.cancel_expected(info.current_game)?;
            }
            if guard.is_some() {
                store::save(&client)?;
            }
        }
    }
    Ok(())
}

enum Command {
    Help,
    List {
        address: Option<String>,
        csv: bool,
    },
    Pair {
        address: String,
        pin: Option<String>,
    },
    Stream {
        address: String,
        app: String,
        settings: Overrides,
    },
    Quit(String),
}

#[derive(Default)]
struct Overrides {
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<u32>,
    bitrate: Option<u32>,
    codec: Option<CodecPreference>,
    audio_channels: Option<u8>,
    hdr: bool,
    chroma_444: bool,
    local_audio: bool,
    decoder: Option<DecoderMode>,
    display: Option<Display>,
    resume: bool,
}

impl Overrides {
    fn playback(&self, mut playback: Playback) -> Playback {
        playback.audio_channels = self.audio_channels.unwrap_or(playback.audio_channels);
        playback.hdr |= self.hdr;
        playback.full_range &= !playback.hdr;
        playback.chroma_444 |= self.chroma_444;
        playback.local_audio |= self.local_audio;
        playback.decoder = self.decoder.unwrap_or(playback.decoder);
        playback.display = self.display.unwrap_or(playback.display);
        playback.auto_bitrate &= self.bitrate.is_none();
        playback
    }

    fn apply(&self, mut profile: Profile) -> (Profile, bool) {
        profile.width = self.width.unwrap_or(profile.width);
        profile.height = self.height.unwrap_or(profile.height);
        profile.fps = self.fps.unwrap_or(profile.fps);
        profile.bitrate_kbps = self.bitrate.unwrap_or(profile.bitrate_kbps);
        if let Some(codec) = self.codec {
            profile.hevc = codec == CodecPreference::Hevc;
        }
        (profile, self.resume)
    }
}

fn parse(args: &[String]) -> Result<Command> {
    let (command, args) = args
        .split_first()
        .context("Укажите команду. Справка: --help")?;
    let mut args = args.iter().map(String::as_str);
    let command = match command.as_str() {
        "--help" | "-h" => Command::Help,
        "list" => {
            let mut address = None;
            let mut csv = false;
            for arg in args.by_ref() {
                if arg == "--csv" && !csv {
                    csv = true;
                } else if !arg.starts_with('-') && address.is_none() {
                    address = Some(arg.to_owned());
                } else {
                    bail!("Недопустимый параметр list: {arg}");
                }
            }
            Command::List { address, csv }
        }
        "pair" => {
            let address = positional(&mut args, "адрес хоста")?;
            let pin = match args.next() {
                None => None,
                Some("--pin") => {
                    let pin = positional(&mut args, "PIN")?;
                    ensure!(
                        pin.len() == 4 && pin.bytes().all(|b| b.is_ascii_digit()),
                        "PIN должен состоять из четырёх цифр"
                    );
                    Some(pin)
                }
                Some(arg) => bail!("Недопустимый параметр pair: {arg}"),
            };
            Command::Pair { address, pin }
        }
        "stream" => {
            let address = positional(&mut args, "адрес хоста")?;
            let app = positional(&mut args, "приложение")?;
            let mut settings = Overrides::default();
            while let Some(arg) = args.next() {
                let target = match arg {
                    "--resume" if !settings.resume => {
                        settings.resume = true;
                        continue;
                    }
                    "--hdr" if !settings.hdr => {
                        settings.hdr = true;
                        continue;
                    }
                    "--444" if !settings.chroma_444 => {
                        settings.chroma_444 = true;
                        continue;
                    }
                    "--local-audio" if !settings.local_audio => {
                        settings.local_audio = true;
                        continue;
                    }
                    "--audio" if settings.audio_channels.is_none() => {
                        settings.audio_channels = Some(match args.next() {
                            Some("2") => 2,
                            Some("6") => 6,
                            Some("8") => 8,
                            _ => bail!("Для --audio укажите 2, 6 или 8"),
                        });
                        continue;
                    }
                    "--decoder" if settings.decoder.is_none() => {
                        settings.decoder = Some(match args.next() {
                            Some("auto") => DecoderMode::Automatic,
                            Some("hardware") => DecoderMode::Hardware,
                            Some("software") => DecoderMode::Software,
                            _ => bail!("Для --decoder укажите auto, hardware или software"),
                        });
                        continue;
                    }
                    "--window-mode" if settings.display.is_none() => {
                        settings.display = Some(match args.next() {
                            Some("windowed") => Display::Windowed,
                            Some("borderless") => Display::Borderless,
                            Some("fullscreen") => Display::Fullscreen,
                            // The system's full screen, a Space of its own.
                            Some("space") if cfg!(target_os = "macos") => Display::Space,
                            _ if cfg!(target_os = "macos") => bail!(
                                "Для --window-mode укажите windowed, borderless, fullscreen или space"
                            ),
                            _ => bail!(
                                "Для --window-mode укажите windowed, borderless или fullscreen"
                            ),
                        });
                        continue;
                    }
                    "--width" => &mut settings.width,
                    "--height" => &mut settings.height,
                    "--fps" => &mut settings.fps,
                    "--bitrate" => &mut settings.bitrate,
                    "--codec" if settings.codec.is_none() => {
                        settings.codec = Some(match args.next() {
                            Some("auto") => CodecPreference::Automatic,
                            Some("h264") => CodecPreference::H264,
                            Some("hevc") => CodecPreference::Hevc,
                            Some("av1") => CodecPreference::Av1,
                            _ => bail!("Для --codec укажите auto, h264, hevc или av1"),
                        });
                        continue;
                    }
                    _ => bail!("Недопустимый параметр stream: {arg}"),
                };
                ensure!(target.is_none(), "Повторный параметр: {arg}");
                *target = Some(
                    positional(&mut args, arg)?
                        .parse()
                        .with_context(|| format!("Неверное значение {arg}"))?,
                );
            }
            Command::Stream {
                address,
                app,
                settings,
            }
        }
        "quit" => Command::Quit(positional(&mut args, "адрес хоста")?),
        _ => bail!("Неизвестная команда. Справка: --help"),
    };
    ensure!(args.next().is_none(), "Лишние параметры. Справка: --help");
    Ok(command)
}

fn positional<'a>(args: &mut impl Iterator<Item = &'a str>, name: &str) -> Result<String> {
    args.next()
        .filter(|value| !value.is_empty() && !value.starts_with('-'))
        .map(str::to_owned)
        .with_context(|| format!("Укажите {name}"))
}

fn find_app(apps: &[App], requested: &str) -> Result<i32> {
    if let Ok(id) = requested.parse::<i32>()
        && apps.iter().any(|app| app.id == id)
    {
        return Ok(id);
    }
    let mut matches = apps.iter().filter(|app| app.title == requested);
    let id = matches
        .next()
        .context("Приложение отсутствует в каталоге")?
        .id;
    ensure!(
        matches.next().is_none(),
        "В каталоге есть несколько приложений с этим именем. Укажите ID."
    );
    Ok(id)
}

fn csv_cell(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn terminal_text(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_control()).collect()
}
