use anyhow::{Context, Result, bail, ensure};
use rustylight_host::Host;
use rustylight_stream::{Config, Event, Stream, StreamOptions};
use rustyshine_protocol::{
    seam::{AudioLayout, PcmFrame, SessionEvent},
    server::ProtocolServer,
};
use std::{
    f32::consts::TAU,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

pub fn run(host: &ProtocolServer, client: &Host, app: i32) -> Result<()> {
    let events = host.session_event_receiver();
    for layout in [AudioLayout::Surround51, AudioLayout::Surround71] {
        host.set_audio_capabilities(move |_| layout);
        let channels = layout.channels();
        ensure!(usize::from(client.info()?.max_audio_channels) == channels);
        let launch =
            client.start_with_media(app, false, (1920, 1080, 60), channels as u8, false, false)?;
        let stream = Stream::connect_with_options(
            Config {
                url: launch.url,
                key: launch.key,
                key_id: launch.key_id,
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate_kbps: 10_000,
                hevc: false,
            },
            StreamOptions {
                audio_channels: channels as u8,
                ..StreamOptions::default()
            },
            Some(launch.remote),
        )?;
        let deadline = Instant::now() + Duration::from_secs(6);
        let pipes = loop {
            if let SessionEvent::StreamsStarted {
                pipes,
                audio_layout,
                ..
            } = events.recv_deadline(deadline)?
            {
                ensure!(audio_layout == layout);
                break pipes;
            }
        };
        let advertised = stream.audio_layout();
        ensure!(advertised.mapping.len() == channels);
        let mut decoder = opus::MSDecoder::new(
            48_000,
            advertised.streams.into(),
            advertised.coupled_streams.into(),
            &advertised.mapping,
        )?;
        pipes.ready.store(true, Ordering::Release);
        let frequency = |ch| 200. * (1 + ch) as f32;
        let samples = (0..4800)
            .flat_map(|index| {
                (0..channels)
                    .map(move |ch| 0.25 * (TAU * frequency(ch) * index as f32 / 48000.).sin())
            })
            .collect();
        pipes
            .audio
            .send(PcmFrame { samples })
            .map_err(|_| anyhow::anyhow!("multichannel source closed"))?;
        let mut pcm = vec![0.; channels * 5760];
        let mut verified = false;
        while let Ok(event) =
            stream.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            match event {
                Event::Audio(bytes) => {
                    let frames = decoder.decode_float(&bytes, &mut pcm, false)?;
                    let energy = |ch, signal| {
                        let (mut real, mut imaginary) = (0., 0.);
                        for (index, frame) in
                            pcm[..frames * channels].chunks_exact(channels).enumerate()
                        {
                            let angle = TAU * frequency(signal) * index as f32 / 48000.;
                            real += frame[ch] * angle.cos();
                            imaginary += frame[ch] * angle.sin();
                        }
                        real * real + imaginary * imaginary
                    };
                    verified |= (0..channels).all(|ch| {
                        (0..channels)
                            .filter(|&signal| signal != ch)
                            .all(|signal| energy(ch, ch) > 1. + 4. * energy(ch, signal))
                    });
                    if verified {
                        break;
                    }
                }
                Event::Error(message) => bail!("surround transport: {message}"),
                _ => (),
            }
        }
        drop(stream);
        client.cancel()?;
        ensure!(
            verified,
            "Did not decode all {channels} independent channel tones"
        );
        println!("Verified {channels} ordered Opus channels over encrypted RTP");
    }
    host.set_audio_capabilities(|_| AudioLayout::Stereo);
    client
        .info()
        .context("checking stereo capability restored")?;
    Ok(())
}
