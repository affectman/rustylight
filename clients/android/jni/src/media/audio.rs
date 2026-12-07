use std::{
    mem,
    ptr::{self, NonNull},
};

use anyhow::{Context, Result, ensure};
use ndk_sys::*;
use rustylight_app::AudioLayout;

const SAMPLE_RATE: i32 = 48_000;
const MAX_PACKET_FRAMES: usize = 5760;
/// One GameStream audio packet: 5 ms at 48 kHz.
const PACKET_FRAMES: i32 = 240;
/// The low-latency buffer grows after underruns up to this many packets.
const MAX_BUFFER_PACKETS: i32 = 4;

struct Builder(NonNull<AAudioStreamBuilder>);

impl Drop for Builder {
    fn drop(&mut self) {
        // SAFETY: The builder is uniquely owned and was created by AAudio_createStreamBuilder.
        unsafe { AAudioStreamBuilder_delete(self.0.as_ptr()) };
    }
}

struct Output(NonNull<AAudioStream>);

impl Drop for Output {
    fn drop(&mut self) {
        // SAFETY: The stream is uniquely owned and synchronous writes are serialized by
        // the audio lock of the native pipeline. No callback runs on this stream.
        unsafe { AAudioStream_close(self.0.as_ptr()) };
    }
}

// SAFETY: AAudio streams may be used from any thread; this one is used only under the audio
// lock of the native pipeline (`media::Audio`).
unsafe impl Send for Output {}

fn status(result: aaudio_result_t, operation: &str) -> Result<()> {
    ensure!(result == AAUDIO_OK, "{operation} ({result})");
    Ok(())
}

pub(super) struct Speaker {
    output: Output,
    decoder: opus::MSDecoder,
    channels: usize,
    pcm: Vec<i16>,
    cursor: usize,
    end: usize,
    effects: Option<i32>,
    drops: u64,
    /// The buffer is sized here (stereo low-latency output); others keep AAudio's default.
    managed: bool,
    burst: i32,
    xruns: i32,
}

impl Speaker {
    pub(super) fn open(layout: &AudioLayout, effects: bool) -> Result<Self> {
        let channels = layout.mapping.len();
        let mask = match channels {
            2 => AAUDIO_CHANNEL_STEREO,
            6 => AAUDIO_CHANNEL_5POINT1,
            8 => AAUDIO_CHANNEL_7POINT1,
            _ => anyhow::bail!("Неизвестная раскладка звука"),
        };
        let decoder = opus::MSDecoder::new(
            SAMPLE_RATE as u32,
            layout.streams,
            layout.coupled_streams,
            &layout.mapping,
        )
        .context("Не удалось создать декодер Opus")?;

        let mut builder = ptr::null_mut();
        // SAFETY: The output variable owns the result after a successful call.
        status(
            unsafe { AAudio_createStreamBuilder(&mut builder) },
            "Создание аудиовыхода",
        )?;
        let builder = Builder(NonNull::new(builder).context("Нет аудиовыхода")?);
        let b = builder.0.as_ptr();
        let mut stream = ptr::null_mut();
        // SAFETY: b is a valid uniquely owned Builder. All enum values are AAudio constants.
        unsafe {
            AAudioStreamBuilder_setDirection(b, AAUDIO_DIRECTION_OUTPUT as i32);
            AAudioStreamBuilder_setSampleRate(b, SAMPLE_RATE);
            AAudioStreamBuilder_setChannelCount(b, channels as i32);
            // The named mask API is optional before Android 32. Prior releases derive the
            // Android output layout from the requested channel count.
            type SetMask = unsafe extern "C" fn(*mut AAudioStreamBuilder, aaudio_channel_mask_t);
            let symbol = libc::dlsym(
                libc::RTLD_DEFAULT,
                c"AAudioStreamBuilder_setChannelMask".as_ptr(),
            );
            ensure!(
                channels == 2 || !symbol.is_null(),
                "AAudio не поддерживает явную многоканальную раскладку"
            );
            if !symbol.is_null() {
                // SAFETY: The resolved NDK symbol has the exact signature above.
                let set_mask: SetMask = mem::transmute(symbol);
                set_mask(b, mask as aaudio_channel_mask_t);
            }
            AAudioStreamBuilder_setFormat(b, AAUDIO_FORMAT_PCM_I16);
            AAudioStreamBuilder_setUsage(b, AAUDIO_USAGE_GAME as i32);
            AAudioStreamBuilder_setContentType(b, AAUDIO_CONTENT_TYPE_MUSIC as i32);
            AAudioStreamBuilder_setSharingMode(b, AAUDIO_SHARING_MODE_SHARED as i32);
            if effects {
                AAudioStreamBuilder_setSessionId(b, AAUDIO_SESSION_ID_ALLOCATE);
            } else if channels == 2 {
                AAudioStreamBuilder_setPerformanceMode(
                    b,
                    AAUDIO_PERFORMANCE_MODE_LOW_LATENCY as i32,
                );
            }
            status(
                AAudioStreamBuilder_openStream(b, &mut stream),
                "Открытие аудиовыхода AAudio",
            )?;
        }
        let output = Output(NonNull::new(stream).context("Нет аудиовыхода")?);
        // SAFETY: output owns a live AAudio stream. These calls read its immutable format.
        let session = unsafe {
            ensure!(
                AAudioStream_getFormat(stream) == AAUDIO_FORMAT_PCM_I16
                    && AAudioStream_getSampleRate(stream) == SAMPLE_RATE
                    && AAudioStream_getChannelCount(stream) == channels as i32,
                "Аудиовыход AAudio выбрал другую раскладку или частоту"
            );
            let burst = AAudioStream_getFramesPerBurst(stream);
            if burst > 0 && channels == 2 && !effects {
                // Room for a whole packet plus a burst: two bursts alone can be less than one
                // 5 ms packet, and every packet then waits for space. AAudio may clamp it.
                let size = burst.saturating_mul(2).max(PACKET_FRAMES + burst);
                let adjusted = AAudioStream_setBufferSizeInFrames(stream, size);
                ensure!(adjusted >= 0, "Настройка аудиобуфера AAudio ({adjusted})");
            }
            let session = if effects {
                let id = AAudioStream_getSessionId(stream);
                ensure!(id > 0, "Для эффектов недоступен аудиосеанс");
                Some(id)
            } else {
                None
            };
            status(
                AAudioStream_requestStart(stream),
                "Запуск аудиовыхода AAudio",
            )?;
            session
        };
        Ok(Self {
            decoder,
            channels,
            pcm: vec![0; MAX_PACKET_FRAMES * channels],
            cursor: 0,
            end: 0,
            effects: session,
            drops: 0,
            managed: channels == 2 && !effects,
            // SAFETY: output owns the live stream; these read its current configuration.
            burst: unsafe { AAudioStream_getFramesPerBurst(output.0.as_ptr()) },
            xruns: unsafe { AAudioStream_getXRunCount(output.0.as_ptr()) },
            output,
        })
    }

    /// An underrun means the device ran dry: give it one more burst of headroom, up to a few
    /// packets, so a busy device stops crackling at the cost of a little latency.
    fn grow_after_underrun(&mut self) {
        if !self.managed || self.burst <= 0 {
            return;
        }
        let stream = self.output.0.as_ptr();
        // SAFETY: the stream is live; the calls read and set its buffer size.
        unsafe {
            let xruns = AAudioStream_getXRunCount(stream);
            if xruns <= self.xruns {
                return;
            }
            self.xruns = xruns;
            let current = AAudioStream_getBufferSizeInFrames(stream);
            let limit = AAudioStream_getBufferCapacityInFrames(stream)
                .min(PACKET_FRAMES * MAX_BUFFER_PACKETS + self.burst);
            if current >= 0 && current < limit {
                let size =
                    AAudioStream_setBufferSizeInFrames(stream, (current + self.burst).min(limit));
                log::info!("Audio underrun {xruns}: buffer {current} -> {size} frames");
            }
        }
    }

    pub(super) fn effect_session(&self) -> Option<i32> {
        self.effects
    }

    pub(super) fn drops(&self) -> u64 {
        self.drops
    }

    pub(super) fn drain(&mut self) -> Result<bool> {
        self.flush_pending()?;
        Ok(self.cursor < self.end)
    }

    pub(super) fn play(&mut self, packet: &[u8]) -> Result<()> {
        self.flush_pending()?;
        if self.cursor < self.end {
            // The device is a whole packet behind: the rest of the old packet goes, not the new
            // one, so the sound stays close to the picture.
            self.drops += 1;
        }
        self.grow_after_underrun();
        // An empty packet stands for a lost one: Opus conceals it. So does a damaged packet.
        let frames = match self.decoder.decode(packet, &mut self.pcm, false) {
            Ok(frames) => frames,
            Err(error) => {
                log::warn!("Opus could not decode a packet, concealed: {error}");
                self.decoder
                    .decode(&[], &mut self.pcm, false)
                    .context("Декодирование Opus")?
            }
        };
        self.cursor = 0;
        self.end = frames * self.channels;
        self.flush_pending()
    }

    fn flush_pending(&mut self) -> Result<()> {
        if self.cursor == self.end {
            return Ok(());
        }
        let remaining = &self.pcm[self.cursor..self.end];
        let frames = remaining.len() / self.channels;
        // SAFETY: remaining contains at least frames complete interleaved frames. The
        // write is synchronous and nonblocking and cannot outlive the borrowed buffer.
        let written = unsafe {
            AAudioStream_write(
                self.output.0.as_ptr(),
                remaining.as_ptr().cast(),
                frames as i32,
                0,
            )
        };
        ensure!(
            written >= 0 && written as usize <= frames,
            "Вывод звука AAudio ({written})"
        );
        self.cursor += written as usize * self.channels;
        Ok(())
    }
}
