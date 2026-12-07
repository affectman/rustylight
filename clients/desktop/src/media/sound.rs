//! Stream audio, decoded and queued on the stream's own receiving thread
//! ([`rustylight_app::Stream::set_audio_sink`]) so sound keeps playing while the player's thread
//! is busy, for example in the modal loop of a window being dragged.
use anyhow::{Result, ensure};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// Audio queued ahead of playback; more delays sound behind the picture.
const TARGET_MS: f64 = 60.;
/// A backlog this large comes from a device stall and is dropped.
const RESET_MS: f64 = 100.;
/// The queue may hold this much at its lowest. Packets arrive at the rate the device plays, so a
/// backlog a network stall left behind never drains by itself: below [`TARGET_MS`] it would
/// keep sound up to 60 ms behind the picture for the rest of the session.
const DRAIN_MS: f64 = 25.;
/// How long the queue must stay above [`DRAIN_MS`] before one packet is skipped.
const DRAIN_WINDOW: Duration = Duration::from_millis(500);

/// An SDL playback queue addressed by its device id. SDL locks the device in every call used
/// here, so any thread may queue, measure or clear it. Without a device ([`Self::silent`]) every
/// call does nothing and the session streams without sound.
pub struct Output {
    /// 0 without a device: SDL's own ids start at 2.
    id: u32,
    channels: usize,
}

impl Output {
    /// Opens 48 kHz 16-bit playback with `channels`. The audio subsystem (`_audio`) must outlive
    /// the device: the player clears the stream's sinks before it drops either.
    pub fn open(_audio: &sdl2::AudioSubsystem, channels: u8) -> Result<Self> {
        let desired = sdl2::sys::SDL_AudioSpec {
            freq: 48_000,
            format: sdl2::sys::AUDIO_S16LSB as u16,
            channels,
            silence: 0,
            samples: 480,
            padding: 0,
            size: 0,
            callback: None,
            userdata: std::ptr::null_mut(),
        };
        // SAFETY: A queue device (no callback) with a spec that lives for the call.
        let id = unsafe {
            sdl2::sys::SDL_OpenAudioDevice(std::ptr::null(), 0, &desired, std::ptr::null_mut(), 0)
        };
        ensure!(id >= 2, "{}", sdl2::get_error());
        Ok(Self {
            id,
            channels: usize::from(channels),
        })
    }

    /// No device: a computer without speakers or headphones (or a virtual machine without a
    /// sound card) still gets the picture and the input.
    pub fn silent(channels: u8) -> Self {
        Self {
            id: 0,
            channels: usize::from(channels),
        }
    }

    fn has_device(&self) -> bool {
        self.id >= 2
    }

    pub fn resume(&self) {
        if self.has_device() {
            // SAFETY: The device is open.
            unsafe { sdl2::sys::SDL_PauseAudioDevice(self.id, 0) };
        }
    }

    pub fn clear(&self) {
        if self.has_device() {
            // SAFETY: The device is open.
            unsafe { sdl2::sys::SDL_ClearQueuedAudio(self.id) };
        }
    }

    /// What is queued and not played yet.
    pub fn queued_ms(&self) -> f64 {
        if !self.has_device() {
            return 0.;
        }
        // SAFETY: The device is open.
        let bytes = unsafe { sdl2::sys::SDL_GetQueuedAudioSize(self.id) };
        f64::from(bytes) / (48. * (2 * self.channels) as f64)
    }

    fn queue(&self, pcm: &[i16]) -> Result<()> {
        if !self.has_device() {
            return Ok(());
        }
        // SAFETY: The device is open and the samples live for the call; SDL copies them.
        let status = unsafe {
            sdl2::sys::SDL_QueueAudio(
                self.id,
                pcm.as_ptr().cast(),
                std::mem::size_of_val(pcm) as u32,
            )
        };
        ensure!(status == 0, "{}", sdl2::get_error());
        Ok(())
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        if self.has_device() {
            // SAFETY: The device was opened by this value and is closed once.
            unsafe { sdl2::sys::SDL_CloseAudioDevice(self.id) };
        }
    }
}

/// Skips a packet now and then while the queue never runs low: the backlog of a stall drains at
/// up to 10 ms a second, too little to hear, instead of keeping sound behind for good.
#[derive(Default)]
struct Drain {
    since: Option<Instant>,
    lowest: f64,
}

impl Drain {
    /// Whether to skip the packet that arrives now, with `queued` ms already waiting.
    fn skip(&mut self, queued: f64, now: Instant) -> bool {
        let since = *self.since.get_or_insert_with(|| {
            self.lowest = queued;
            now
        });
        self.lowest = self.lowest.min(queued);
        if now.saturating_duration_since(since) < DRAIN_WINDOW {
            return false;
        }
        let skip = self.lowest > DRAIN_MS;
        self.since = Some(now);
        self.lowest = queued;
        skip
    }
}

/// The session's sound: Opus decoding with concealment and the latency policy, wherever the
/// packets come from.
pub struct Sound {
    output: Output,
    decoder: Mutex<(opus::MSDecoder, Vec<i16>, Drain)>,
    /// Sound is not queued (the window lost focus with "mute when unfocused").
    muted: AtomicBool,
    errors: AtomicU64,
}

impl Sound {
    pub fn new(output: Output, decoder: opus::MSDecoder) -> Self {
        let pcm = vec![0; 5760 * output.channels];
        Self {
            output,
            decoder: Mutex::new((decoder, pcm, Drain::default())),
            muted: AtomicBool::new(false),
            errors: AtomicU64::new(0),
        }
    }

    /// A new connection may bring another channel layout.
    pub fn set_decoder(&self, decoder: opus::MSDecoder) {
        self.decoder.lock().expect("audio decoder poisoned").0 = decoder;
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub fn output(&self) -> &Output {
        &self.output
    }

    /// Decodes one Opus packet and queues it. A packet Opus cannot decode is concealed instead
    /// of ending the session; above the target one packet is skipped, a backlog that never
    /// runs down is drained a packet at a time, and what a device stall piled up is dropped at
    /// once, to keep sound close to the picture.
    pub fn play(&self, packet: &[u8]) {
        let mut guard = self.decoder.lock().expect("audio decoder poisoned");
        let (decoder, pcm, drain) = &mut *guard;
        let frames = match decoder.decode(packet, pcm, false) {
            Ok(frames) => Some(frames),
            Err(error) => {
                if self.errors.fetch_add(1, Ordering::Relaxed) == 0 {
                    eprintln!("Opus could not decode a packet: {error}");
                }
                decoder.decode(&[], pcm, false).ok()
            }
        };
        let queued = self.output.queued_ms();
        if queued > RESET_MS {
            self.output.clear();
        }
        // Decoded anyway: Opus keeps its state, so the next packet plays cleanly.
        let drained = drain.skip(queued, Instant::now());
        if let Some(frames) = frames
            && queued <= TARGET_MS
            && !drained
            && !self.muted.load(Ordering::Relaxed)
            && let Err(error) = self.output.queue(&pcm[..frames * self.output.channels])
            && self.errors.fetch_add(1, Ordering::Relaxed) == 0
        {
            eprintln!("Audio output failed: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Packets every 5 ms with the queue at `queued` ms; how many were skipped.
    fn skipped(drain: &mut Drain, start: Instant, from_ms: u64, to_ms: u64, queued: f64) -> usize {
        (from_ms..to_ms)
            .step_by(5)
            .filter(|&ms| drain.skip(queued, start + Duration::from_millis(ms)))
            .count()
    }

    #[test]
    fn a_standing_backlog_drains_and_a_healthy_queue_is_left_alone() {
        let start = Instant::now();
        let mut drain = Drain::default();
        // A stall left 55 ms behind: one packet a window goes, 10 ms a second.
        assert_eq!(skipped(&mut drain, start, 0, 2_000, 55.), 3);
        // Down to a healthy queue that dips low between device reads: nothing is skipped.
        let mut healthy = Drain::default();
        let dipping = (0..4_000)
            .step_by(5)
            .filter(|&ms| {
                let queued = if ms % 10 == 0 { 8. } else { 18. };
                healthy.skip(queued, start + Duration::from_millis(ms))
            })
            .count();
        assert_eq!(dipping, 0);
        // A window that saw the queue run low skips nothing, even if it ends high.
        let mut spiky = Drain::default();
        assert!(!spiky.skip(10., start));
        assert_eq!(skipped(&mut spiky, start, 5, 505, 40.), 0);
    }

    #[test]
    fn without_a_device_the_output_does_nothing() {
        let output = Output::silent(2);
        output.resume();
        output.clear();
        assert_eq!(output.queued_ms(), 0.);
        assert!(output.queue(&[0; 960]).is_ok());
    }
}
