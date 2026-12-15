//! What a session reports: the optional metrics file, the latest sample for the panel and the
//! text file of the benchmark tooling.
use super::diagnostics::{self, Recorder, Sample};
use crate::media::video::{DecodeStats, Decoder};
use anyhow::Result;
use rustylight_app::{Client, Profile, StreamOptions, VideoCodec};
use std::{io::Write, time::Instant};

pub(super) struct Reporting {
    pub(super) recorder: Option<Recorder>,
    pub(super) latest: Sample,
    pub(super) origin: Instant,
    pub(super) failure: Option<String>,
    pub(super) codec: Option<VideoCodec>,
    pub(super) video_notice: Option<String>,
    /// Shown once the stream is up: the session has no sound device.
    pub(super) audio_notice: Option<String>,
}
impl Reporting {
    /// `host` is the id of the computer the session runs on: the report says where it
    /// belongs, so that the launcher can send it there.
    pub(super) fn new(
        enabled: bool,
        profile: Profile,
        options: StreamOptions,
        host: Option<&str>,
    ) -> Self {
        let opened = enabled.then(|| -> Result<Recorder> {
            let mut recorder = Recorder::create_in(&diagnostics::directory()?, profile, options)?;
            if let Some(host) = host {
                recorder.host(host)?;
            }
            Ok(recorder)
        });
        let (recorder, failure) = match opened {
            Some(Ok(recorder)) => {
                eprintln!("Файл метрик: {}", recorder.path().display());
                (Some(recorder), None)
            }
            Some(Err(error)) => (None, Some(format!("{error:#}"))),
            None => (None, None),
        };
        let origin = recorder
            .as_ref()
            .map_or_else(Instant::now, Recorder::origin);
        let mut report = Self {
            recorder,
            latest: Sample::default(),
            origin,
            failure,
            codec: None,
            video_notice: None,
            audio_notice: None,
        };
        report.event("starting");
        report
    }
    fn record(&mut self, action: impl FnOnce(&mut Recorder) -> Result<()>) {
        if let Some(recorder) = &mut self.recorder
            && let Err(error) = action(recorder)
        {
            eprintln!("Запись метрик остановлена: {error:#}");
            self.failure = Some(format!("{error:#}"));
            self.recorder = None;
        }
    }
    pub(super) fn event(&mut self, event: &str) {
        self.record(|recorder| recorder.event(event));
    }
    pub(super) fn sample(&mut self, mut sample: Sample) {
        sample.video_codec = self.codec;
        self.record(|recorder| recorder.sample(&sample));
        self.latest = sample;
    }
    pub(super) fn overlay_text(&self, profile: Profile) -> String {
        let mut text = self.latest.overlay_text(profile, self.recorder.is_some());
        if self.failure.is_some() {
            text.push_str("\nRecording failed. Details appear after disconnect.");
        }
        if let Some(notice) = &self.video_notice {
            text.push('\n');
            text.push_str(&crate::tr(notice));
        }
        text
    }
    pub(super) fn finish(&mut self, success: bool) -> Result<()> {
        self.latest.finish_at(self.origin.elapsed());
        self.event(if success { "stopped" } else { "error" });
        let summary = self.latest.clone();
        self.record(|recorder| recorder.finish(&summary));
        if let Some(error) = &self.failure {
            anyhow::bail!("Не удалось сохранить отчёт метрик: {error}");
        }
        Ok(())
    }
}

/// Counts of the current connection and the clocks of the session.
pub(super) struct Counters {
    /// Frames and bytes the decoder received on this connection.
    pub(super) received: u64,
    pub(super) video_bytes: u64,
    /// How many times the connection was resumed.
    pub(super) recovered: u32,
    /// When this connection started: the benchmark line counts from here.
    pub(super) started: Instant,
    pub(super) last_stats: Instant,
    /// When the stream first came up: the run limit of tests counts from here.
    pub(super) playback_start: Instant,
    /// When the report began, before the host was asked to start anything.
    pub(super) session_start: Instant,
    /// The first frame of the session reached the decoder: its start is known.
    pub(super) first_frame: bool,
}

impl Counters {
    pub(super) fn new(session_start: Instant) -> Self {
        let started = Instant::now();
        Self {
            received: 0,
            video_bytes: 0,
            recovered: 0,
            started,
            last_stats: started,
            playback_start: Instant::now(),
            session_start,
            first_frame: false,
        }
    }

    /// The start of the session, once its first frame reached the decoder: how long the
    /// host took to start the stream, and the first frame after it, in milliseconds.
    pub(super) fn startup(&mut self, now: Instant) -> Option<(u128, u128)> {
        if std::mem::replace(&mut self.first_frame, true) {
            return None;
        }
        let since = |at: Instant| at.saturating_duration_since(self.session_start).as_millis();
        Some((since(self.playback_start), since(now)))
    }
}

impl Reporting {
    /// The start of the session, in the log and in the session report.
    pub(super) fn startup(&mut self, to_stream_ms: u128, to_first_frame_ms: u128) {
        eprintln!(
            "Stream start: {to_stream_ms} ms to the stream, {to_first_frame_ms} ms to the first frame"
        );
        self.record(|recorder| recorder.startup(to_stream_ms, to_first_frame_ms));
    }
}

/// Frames shown on this connection; nothing is shown while it is being recovered.
pub(super) fn presentation_count(decoder: &Decoder, recovering: bool) -> Option<u64> {
    decoder
        .presented()
        .map(|count| if recovering { 0 } else { count })
}

pub(super) fn write_stats(
    file: &mut impl Write,
    client: &Client,
    started: Instant,
    frames: (u64, Option<u64>),
    decoded: DecodeStats,
    reconnects: u32,
) -> Result<()> {
    let sec = started.elapsed().as_secs_f64().max(0.000001);
    let (received, presented) = frames;
    if let Some(count) = presented {
        write!(file, "video_presented_fps={:.2} ", count as f64 / sec)?;
    }
    let m = client.stream_metrics().unwrap_or_default();
    writeln!(
        file,
        "elapsed_s={sec:.3} video_received_fps={:.2} video_present_submissions_fps={:.2} decode_and_submit_avg_ms={:.3} video_decode_queue_avg_ms={:.3} reconnects={reconnects} video_complete={} video_queue_drops={} video_decode_queue_drops={} audio_queue_drops={} video_queue_avg_ms={:.3} video_replaced={}",
        received as f64 / sec,
        decoded.submitted as f64 / sec,
        decoded.time.as_secs_f64() * 1000. / decoded.samples.max(1) as f64,
        decoded.waiting.as_secs_f64() * 1000. / decoded.samples.max(1) as f64,
        m.video_complete,
        m.video_queue_drops,
        decoded.queue_drops,
        m.audio_queue_drops,
        m.video_queue_total_us as f64 / m.video_dequeued.max(1) as f64 / 1000.,
        decoded.replaced
    )?;
    file.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_recording_creates_no_recorder() {
        let origin = Instant::now();
        let mut counters = Counters::new(origin);
        let first = counters.startup(origin + std::time::Duration::from_millis(1500));
        assert!(
            first.is_some_and(|(to_stream, to_frame)| to_stream <= to_frame && to_frame == 1500)
        );
        assert_eq!(counters.startup(origin), None, "the start is told once");
        let mut report = Reporting::new(false, Profile::default(), StreamOptions::default(), None);
        assert!(report.recorder.is_none());
        report.sample(Sample::default());
        report.finish(true).unwrap();
    }
}
