//! The client microphone for the Rustyshine microphone extension: SDL capture,
//! 48 kHz mono, Opus in 10 ms packets sent best-effort over the control channel.
use anyhow::{Result, anyhow};
use rustylight_app::Stream;
use sdl2::{
    AudioSubsystem,
    audio::{AudioCallback, AudioDevice, AudioSpecDesired},
};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

const FRAME: usize = 480;

struct Capture(SyncSender<Vec<i16>>);

impl AudioCallback for Capture {
    type Channel = i16;
    fn callback(&mut self, input: &mut [i16]) {
        // A stalled stream drops audio instead of growing latency.
        let _ = self.0.try_send(input.to_vec());
    }
}

pub struct Microphone {
    device: AudioDevice<Capture>,
    captured: Receiver<Vec<i16>>,
    encoder: opus::Encoder,
    pending: Vec<i16>,
    packet: Vec<u8>,
    sequence: u16,
}

impl Microphone {
    pub fn open(audio: &AudioSubsystem) -> Result<Self> {
        let (tx, captured) = sync_channel(32);
        let device = audio
            .open_capture(
                None,
                &AudioSpecDesired {
                    freq: Some(48_000),
                    channels: Some(1),
                    samples: Some(FRAME as u16),
                },
                |_| Capture(tx),
            )
            .map_err(|e| anyhow!("Микрофон недоступен: {e}"))?;
        let mut encoder =
            opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Voip)?;
        encoder.set_bitrate(opus::Bitrate::Bits(32_000))?;
        device.resume();
        Ok(Self {
            device,
            captured,
            encoder,
            pending: Vec::with_capacity(FRAME * 4),
            packet: vec![0; 1000],
            sequence: 0,
        })
    }

    /// Encode and send what was captured since the last call.
    pub fn pump(&mut self, stream: &Stream) -> Result<()> {
        for chunk in self.captured.try_iter() {
            self.pending.extend(chunk);
        }
        // Keep at most 100 ms queued if the loop was busy.
        if self.pending.len() > FRAME * 10 {
            let excess = self.pending.len() - FRAME * 10;
            self.pending.drain(..excess);
        }
        while self.pending.len() >= FRAME {
            let size = self
                .encoder
                .encode(&self.pending[..FRAME], &mut self.packet)?;
            self.pending.drain(..FRAME);
            stream.send_microphone(self.sequence, self.packet[..size].to_vec())?;
            self.sequence = self.sequence.wrapping_add(1);
        }
        Ok(())
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        self.device.pause();
    }
}
