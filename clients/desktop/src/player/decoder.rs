//! The session's decoders: opening the video decoder with its fallbacks, reopening it after a
//! device fault, and handing the stream's media to it and to the sound output.
use super::test_hooks::Recorder;
use crate::{
    config::settings::{CodecPreference, DecoderMode, Playback, given_up},
    media::{
        sound::Sound,
        video::{Decoder, Output, Reopens},
    },
};
use anyhow::{Context, Result, ensure};
use rustylight_app::{Client, MediaSinks, Profile, StreamOptions, VideoCodec};
use std::{
    ops::{Deref, DerefMut},
    sync::Arc,
    time::{Duration, Instant},
};

/// The session's video decoder. The slot is empty only while the decoder is replaced: the old
/// one has to let go of the window before another opens on it.
pub(super) struct DecoderSlot(Option<Decoder>);

impl DecoderSlot {
    pub(super) fn new(decoder: Decoder) -> Self {
        Self(Some(decoder))
    }

    /// Closes the decoder, then opens another with `open`. A failed `open` ends the session,
    /// so nothing reads the empty slot.
    pub(super) fn replace_with(&mut self, open: impl FnOnce() -> Result<Decoder>) -> Result<()> {
        self.0 = None;
        self.0 = Some(open()?);
        Ok(())
    }
}

impl Deref for DecoderSlot {
    type Target = Decoder;

    fn deref(&self) -> &Decoder {
        self.0.as_ref().expect("the video decoder is open")
    }
}

impl DerefMut for DecoderSlot {
    fn deref_mut(&mut self) -> &mut Decoder {
        self.0.as_mut().expect("the video decoder is open")
    }
}

/// The decoder a session starts with. The display or this device's decoder may lack HDR10 or
/// 4:4:4 the host can encode, or (automatic choice) the codec itself: what still works is tried
/// before giving up. `options` becomes what was opened, and the notice says what changed.
pub(super) fn open_first(
    window: &sdl2::video::Window,
    profile: Profile,
    options: &mut StreamOptions,
    settings: Playback,
    preference: CodecPreference,
    host_modes: u32,
) -> Result<(Decoder, Option<String>)> {
    let error = match open_decoder(window, profile, *options, settings) {
        Ok(decoder) => return Ok((decoder, None)),
        Err(error) => error,
    };
    let (decoder, used) =
        open_degraded(window, profile, *options, settings, preference, host_modes).ok_or(error)?;
    let changed_codec = used.video_codec(profile.hevc) != options.video_codec(profile.hevc);
    let notice = match given_up(*options, used) {
        Some(notice) => notice.to_owned(),
        None if changed_codec => format!(
            "Декодер этого устройства не запустился, выбран {}.",
            codec_label(used.video_codec(profile.hevc))
        ),
        None => "Видеодекодер открыт со второй попытки.".to_owned(),
    };
    *options = used;
    Ok((decoder, Some(notice)))
}

pub(super) fn open_decoder(
    window: &sdl2::video::Window,
    profile: Profile,
    options: StreamOptions,
    settings: Playback,
) -> Result<Decoder> {
    let open = |software| {
        Decoder::open_with_options(
            window,
            profile,
            options,
            Output {
                vsync: settings.vsync,
                frame_pacing: settings.frame_pacing,
                smooth: settings.smooth_presentation,
                software,
                scaling: settings.scaling,
            },
        )
    };
    match settings.decoder {
        DecoderMode::Hardware => open(false),
        DecoderMode::Software => open(true),
        DecoderMode::Automatic => open(false).or_else(|hardware| {
            open(true).with_context(|| format!("Аппаратный декодер недоступен: {hardware:#}"))
        }),
    }
}

/// Opens the decoder again after a device fault, with a short backoff. A few reopens a minute
/// keep the session; more, or a decoder that does not come back within five seconds, end it.
pub(super) fn reopen_decoder(
    window: &sdl2::video::Window,
    profile: Profile,
    options: StreamOptions,
    settings: Playback,
    reopens: &mut Reopens,
    reason: &str,
) -> Result<Decoder> {
    ensure!(
        reopens.allow(Instant::now()),
        "Видеодекодер снова вышел из строя: {reason}"
    );
    eprintln!("Reopening the video decoder: {reason}");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut delay = Duration::from_millis(250);
    loop {
        match open_decoder(window, profile, options, settings) {
            Ok(decoder) => return Ok(decoder),
            Err(error) if Instant::now() + delay < deadline => {
                eprintln!("The video decoder is not back yet: {error:#}");
                std::thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_secs(2));
            }
            Err(error) => {
                return Err(error.context(format!(
                    "Не удалось перезапустить видеодекодер после ошибки: {reason}"
                )));
            }
        }
    }
}

pub(super) fn codec_label(codec: VideoCodec) -> &'static str {
    match codec {
        VideoCodec::H264 => "H.264",
        VideoCodec::Hevc => "HEVC",
        VideoCodec::Av1 => "AV1",
    }
}

/// After the first decoder failed to open: the same codec without 4:4:4, without HDR10, without
/// both, then (automatic choice only) the other codecs the host offers in the same order.
pub(super) fn open_degraded(
    window: &sdl2::video::Window,
    profile: Profile,
    options: StreamOptions,
    settings: Playback,
    preference: CodecPreference,
    host_modes: u32,
) -> Option<(Decoder, StreamOptions)> {
    let mut variants = Vec::new();
    for (hdr, chroma_444) in [
        (options.hdr, options.chroma_444),
        (options.hdr, false),
        (false, options.chroma_444),
        (false, false),
    ] {
        let variant = StreamOptions {
            hdr,
            chroma_444,
            ..options
        };
        if !variants.contains(&variant) {
            variants.push(variant);
        }
    }
    let original = options.video_codec(profile.hevc);
    let mut codecs = vec![original];
    if preference == CodecPreference::Automatic {
        codecs.extend(
            [VideoCodec::Hevc, VideoCodec::H264]
                .into_iter()
                .filter(|&codec| codec != original),
        );
    }
    for codec in codecs {
        for variant in &variants {
            let candidate = StreamOptions {
                codec: Some(codec),
                ..*variant
            };
            if candidate == options || !rustylight_app::supports_video(host_modes, codec, candidate)
            {
                continue;
            }
            match open_decoder(window, profile, candidate, settings) {
                Ok(decoder) => return Some((decoder, candidate)),
                Err(error) => eprintln!("{codec:?} {variant:?}: {error:#}"),
            }
        }
    }
    None
}

/// Takes the stream's video and audio away from the player's loop: both are handled on the
/// stream's receiving thread from now on.
pub(super) fn attach_sinks(
    client: &Client,
    decoder: &Decoder,
    sound: &Arc<Sound>,
    recorder: Option<&Arc<Recorder>>,
) -> Option<MediaSinks> {
    let stream = client.stream()?;
    decoder.report_to(stream.decoder_report());
    let sink = decoder.sink();
    match recorder.cloned() {
        Some(recorder) => stream.set_video_sink(move |unit| {
            recorder.video(&unit);
            sink(unit)
        }),
        None => stream.set_video_sink(sink),
    }
    let sound = sound.clone();
    stream.set_audio_sink(move |packet| sound.play(&packet));
    Some(stream.media_sinks())
}

/// Clears the stream's media sinks when the session's media objects go.
pub(super) struct SinkGuard(pub(super) Option<MediaSinks>);

impl Drop for SinkGuard {
    fn drop(&mut self) {
        if let Some(sinks) = &self.0 {
            sinks.clear();
        }
    }
}

pub(super) fn decoder_for_audio(client: &Client, channels: u8) -> Result<opus::MSDecoder> {
    if let Some(layout) = client.audio_layout() {
        ensure!(
            layout.mapping.len() == usize::from(channels),
            "Хост согласовал другую раскладку аудиоканалов"
        );
        return Ok(opus::MSDecoder::new(
            48_000,
            layout.streams,
            layout.coupled_streams,
            &layout.mapping,
        )?);
    }
    ensure!(channels == 2, "Хост не сообщил раскладку звуковых каналов");
    Ok(opus::MSDecoder::new(48_000, 1, 1, &[0, 1])?)
}
