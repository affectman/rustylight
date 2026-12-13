use anyhow::{Context, Result, bail, ensure};
use rustylight_app::{Profile, StreamMetrics, StreamOptions, VideoCodec};
use serde::Serialize;
use std::{
    fs::{File, OpenOptions},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub fn directory() -> Result<PathBuf> {
    #[cfg(windows)]
    if let Some(path) = std::env::var_os("RUSTYLIGHT_PROFILE_DIR") {
        return Ok(PathBuf::from(path).join("logs"));
    }
    Ok(dirs::data_local_dir()
        .context("Не найден каталог данных приложения")?
        .join("Rustylight")
        .join("logs"))
}

#[derive(Clone, Copy, Default)]
pub struct Totals {
    pub received: u64,
    pub submitted: u64,
    pub presented: Option<u64>,
    pub video_bytes: u64,
    pub decode_time: Duration,
    pub decode_wait: Duration,
    pub decode_samples: u64,
    pub decoder_queue_drops: u64,
    pub stream: StreamMetrics,
}

impl Totals {
    fn add(self, other: Self) -> Self {
        Self {
            received: self.received.saturating_add(other.received),
            submitted: self.submitted.saturating_add(other.submitted),
            presented: self
                .presented
                .zip(other.presented)
                .map(|(a, b)| a.saturating_add(b)),
            video_bytes: self.video_bytes.saturating_add(other.video_bytes),
            decode_time: self.decode_time.saturating_add(other.decode_time),
            decode_wait: self.decode_wait.saturating_add(other.decode_wait),
            decode_samples: self.decode_samples.saturating_add(other.decode_samples),
            decoder_queue_drops: self
                .decoder_queue_drops
                .saturating_add(other.decoder_queue_drops),
            stream: StreamMetrics {
                video_complete: self
                    .stream
                    .video_complete
                    .saturating_add(other.stream.video_complete),
                video_dequeued: self
                    .stream
                    .video_dequeued
                    .saturating_add(other.stream.video_dequeued),
                video_queue_total_us: self
                    .stream
                    .video_queue_total_us
                    .saturating_add(other.stream.video_queue_total_us),
                video_queue_max_us: self
                    .stream
                    .video_queue_max_us
                    .max(other.stream.video_queue_max_us),
                video_queue_drops: self
                    .stream
                    .video_queue_drops
                    .saturating_add(other.stream.video_queue_drops),
                audio_queue_drops: self
                    .stream
                    .audio_queue_drops
                    .saturating_add(other.stream.audio_queue_drops),
                control_rtt_us: other.stream.control_rtt_us,
                control_jitter_us: other.stream.control_jitter_us,
                video_network_drops: self
                    .stream
                    .video_network_drops
                    .saturating_add(other.stream.video_network_drops),
                host_processing_total_us: self
                    .stream
                    .host_processing_total_us
                    .saturating_add(other.stream.host_processing_total_us),
                host_processing_samples: self
                    .stream
                    .host_processing_samples
                    .saturating_add(other.stream.host_processing_samples),
                video_packets_expected: self
                    .stream
                    .video_packets_expected
                    .saturating_add(other.stream.video_packets_expected),
                video_packets_received: self
                    .stream
                    .video_packets_received
                    .saturating_add(other.stream.video_packets_received),
                video_fec_repaired: self
                    .stream
                    .video_fec_repaired
                    .saturating_add(other.stream.video_fec_repaired),
                host_bitrate_kbps: other.stream.host_bitrate_kbps,
                latency_samples: self
                    .stream
                    .latency_samples
                    .saturating_add(other.stream.latency_samples),
                latency_total_us: self
                    .stream
                    .latency_total_us
                    .saturating_add(other.stream.latency_total_us),
                latency_last_us: other.stream.latency_last_us.or(self.stream.latency_last_us),
                video_assembled: self
                    .stream
                    .video_assembled
                    .saturating_add(other.stream.video_assembled),
                video_assembly_total_us: self
                    .stream
                    .video_assembly_total_us
                    .saturating_add(other.stream.video_assembly_total_us),
                video_fec_total_us: self
                    .stream
                    .video_fec_total_us
                    .saturating_add(other.stream.video_fec_total_us),
                video_receive_buffer: other
                    .stream
                    .video_receive_buffer
                    .or(self.stream.video_receive_buffer),
                video_receive_cpu_us: self
                    .stream
                    .video_receive_cpu_us
                    .saturating_add(other.stream.video_receive_cpu_us),
                decoder_decoded: add_reported(
                    self.stream.decoder_decoded,
                    other.stream.decoder_decoded,
                ),
                decoder_dropped: add_reported(
                    self.stream.decoder_dropped,
                    other.stream.decoder_dropped,
                ),
            },
        }
    }
}

/// Two connections' totals of a count the application may not report.
fn add_reported(before: Option<u64>, after: Option<u64>) -> Option<u64> {
    match (before, after) {
        (Some(before), Some(after)) => Some(before.saturating_add(after)),
        (before, after) => after.or(before),
    }
}

#[derive(Clone, Default, Serialize)]
pub struct Sample {
    pub elapsed_s: f64,
    pub interval_s: f64,
    pub video_received_fps: f64,
    pub video_present_submissions_fps: f64,
    pub video_presented_fps: Option<f64>,
    pub interval_video_received_fps: f64,
    pub interval_video_present_submissions_fps: f64,
    pub interval_video_presented_fps: Option<f64>,
    pub video_payload_mbps: f64,
    pub video_received: u64,
    pub video_present_submissions: u64,
    pub video_presented: Option<u64>,
    pub video_payload_bytes: u64,
    pub decode_and_submit_avg_ms: f64,
    pub interval_decode_and_submit_avg_ms: f64,
    pub video_complete: u64,
    pub video_dequeued: u64,
    pub video_queue_avg_ms: f64,
    pub interval_video_queue_avg_ms: f64,
    pub video_queue_max_ms: f64,
    pub video_queue_drops: u64,
    pub video_decode_queue_drops: u64,
    pub video_decode_queue_avg_ms: f64,
    pub interval_video_decode_queue_avg_ms: f64,
    pub audio_queue_drops: u64,
    pub audio_buffer_ms: Option<f64>,
    pub control_rtt_ms: Option<f64>,
    pub control_jitter_ms: Option<f64>,
    pub video_network_drops: u64,
    pub host_processing_avg_ms: Option<f64>,
    /// Video packets lost on the network before FEC, from RTP sequence numbers.
    pub video_packets_expected: u64,
    pub video_packets_lost: u64,
    pub interval_video_packet_loss_percent: Option<f64>,
    pub video_fec_repaired: u64,
    /// Rustyshine adaptive bitrate target.
    pub host_bitrate_mbps: Option<f64>,
    /// Rustyshine latency probes: input sent until the first changed frame arrived.
    pub latency_samples: u64,
    pub interval_input_to_frame_avg_ms: Option<f64>,
    pub input_to_frame_last_ms: Option<f64>,
    /// The probe result plus queue and decode time: input until the frame is handed to
    /// presentation. Confirmed display is not included.
    pub interval_input_to_submit_avg_ms: Option<f64>,
    pub video_codec: Option<VideoCodec>,
    pub reconnects: u32,
    /// First packet of a frame until the frame is complete, FEC included.
    pub frame_assembly_avg_ms: Option<f64>,
    pub interval_frame_assembly_avg_ms: Option<f64>,
    /// FEC recovery time per repaired block.
    pub fec_repair_avg_us: Option<f64>,
    /// The video socket's receive buffer as the system set it (Linux and Android report
    /// twice the size and cap it at `net.core.rmem_max`).
    pub video_receive_buffer_bytes: Option<u64>,
    /// The thread that receives and reassembles video, in percent of one core.
    pub interval_video_receive_cpu_percent: Option<f64>,
}

fn ratio(numerator: f64, denominator: f64) -> f64 {
    if denominator > 0. {
        numerator / denominator
    } else {
        0.
    }
}

pub struct Sampler {
    previous: Totals,
    previous_elapsed: Duration,
    completed: Totals,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Self {
        Self {
            previous: Totals::default(),
            previous_elapsed: Duration::ZERO,
            completed: Totals {
                presented: Some(0),
                ..Totals::default()
            },
        }
    }

    /// Take a final sample before resetting the decoder/connection counters.
    pub fn reset_connection(&mut self) {
        self.completed = self.completed.add(self.previous);
        self.previous = Totals::default();
    }

    pub fn sample(
        &mut self,
        elapsed: Duration,
        totals: Totals,
        reconnects: u32,
        audio_buffer_ms: f64,
    ) -> Sample {
        let elapsed = elapsed.max(self.previous_elapsed);
        let seconds = elapsed.as_secs_f64();
        let interval = elapsed.saturating_sub(self.previous_elapsed).as_secs_f64();
        let received = totals.received.saturating_sub(self.previous.received);
        let submitted = totals.submitted.saturating_sub(self.previous.submitted);
        let presented = totals
            .presented
            .map(|count| count.saturating_sub(self.previous.presented.unwrap_or(0)));
        let bytes = totals.video_bytes.saturating_sub(self.previous.video_bytes);
        let decode = totals.decode_time.saturating_sub(self.previous.decode_time);
        let decode_wait = totals.decode_wait.saturating_sub(self.previous.decode_wait);
        let decode_samples = totals
            .decode_samples
            .saturating_sub(self.previous.decode_samples);
        let dequeued = totals
            .stream
            .video_dequeued
            .saturating_sub(self.previous.stream.video_dequeued);
        let queue_us = totals
            .stream
            .video_queue_total_us
            .saturating_sub(self.previous.stream.video_queue_total_us);
        let cumulative = self.completed.add(totals);
        let assembled = totals
            .stream
            .video_assembled
            .saturating_sub(self.previous.stream.video_assembled);
        let assembly_us = totals
            .stream
            .video_assembly_total_us
            .saturating_sub(self.previous.stream.video_assembly_total_us);
        let receive_cpu_us = totals
            .stream
            .video_receive_cpu_us
            .saturating_sub(self.previous.stream.video_receive_cpu_us);
        let expected = totals
            .stream
            .video_packets_expected
            .saturating_sub(self.previous.stream.video_packets_expected);
        let arrived = totals
            .stream
            .video_packets_received
            .saturating_sub(self.previous.stream.video_packets_received);
        let probes = totals
            .stream
            .latency_samples
            .saturating_sub(self.previous.stream.latency_samples);
        let probe_us = totals
            .stream
            .latency_total_us
            .saturating_sub(self.previous.stream.latency_total_us);
        let input_to_frame = (probes > 0).then(|| probe_us as f64 / 1000. / probes as f64);
        let queue_ms = ratio(queue_us as f64 / 1000., dequeued as f64);
        let decode_ms = ratio(decode.as_secs_f64() * 1000., decode_samples as f64);
        let decode_queue_ms = ratio(decode_wait.as_secs_f64() * 1000., decode_samples as f64);
        let result = Sample {
            video_packets_expected: cumulative.stream.video_packets_expected,
            video_packets_lost: cumulative
                .stream
                .video_packets_expected
                .saturating_sub(cumulative.stream.video_packets_received),
            interval_video_packet_loss_percent: (expected > 0)
                .then(|| expected.saturating_sub(arrived) as f64 * 100. / expected as f64),
            video_fec_repaired: cumulative.stream.video_fec_repaired,
            host_bitrate_mbps: totals
                .stream
                .host_bitrate_kbps
                .map(|kbps| kbps as f64 / 1000.),
            latency_samples: cumulative.stream.latency_samples,
            interval_input_to_frame_avg_ms: input_to_frame,
            input_to_frame_last_ms: cumulative
                .stream
                .latency_last_us
                .map(|us| us as f64 / 1000.),
            interval_input_to_submit_avg_ms: input_to_frame
                .map(|ms| ms + queue_ms + decode_queue_ms + decode_ms),
            elapsed_s: seconds,
            interval_s: interval,
            video_received_fps: ratio(cumulative.received as f64, seconds),
            video_present_submissions_fps: ratio(cumulative.submitted as f64, seconds),
            video_presented_fps: cumulative
                .presented
                .map(|count| ratio(count as f64, seconds)),
            interval_video_received_fps: ratio(received as f64, interval),
            interval_video_present_submissions_fps: ratio(submitted as f64, interval),
            interval_video_presented_fps: presented.map(|count| ratio(count as f64, interval)),
            video_payload_mbps: ratio(bytes as f64 * 8. / 1_000_000., interval),
            video_received: cumulative.received,
            video_present_submissions: cumulative.submitted,
            video_presented: cumulative.presented,
            video_payload_bytes: cumulative.video_bytes,
            decode_and_submit_avg_ms: ratio(
                cumulative.decode_time.as_secs_f64() * 1000.,
                cumulative.decode_samples as f64,
            ),
            interval_decode_and_submit_avg_ms: decode_ms,
            video_complete: cumulative.stream.video_complete,
            video_dequeued: cumulative.stream.video_dequeued,
            video_queue_avg_ms: ratio(
                cumulative.stream.video_queue_total_us as f64 / 1000.,
                cumulative.stream.video_dequeued as f64,
            ),
            interval_video_queue_avg_ms: ratio(queue_us as f64 / 1000., dequeued as f64),
            video_queue_max_ms: cumulative.stream.video_queue_max_us as f64 / 1000.,
            video_queue_drops: cumulative.stream.video_queue_drops,
            video_decode_queue_drops: cumulative.decoder_queue_drops,
            video_decode_queue_avg_ms: ratio(
                cumulative.decode_wait.as_secs_f64() * 1000.,
                cumulative.decode_samples as f64,
            ),
            interval_video_decode_queue_avg_ms: decode_queue_ms,
            audio_queue_drops: cumulative.stream.audio_queue_drops,
            audio_buffer_ms: (audio_buffer_ms.is_finite() && audio_buffer_ms >= 0.)
                .then_some(audio_buffer_ms),
            control_rtt_ms: totals.stream.control_rtt_us.map(|us| us as f64 / 1000.),
            control_jitter_ms: totals.stream.control_jitter_us.map(|us| us as f64 / 1000.),
            video_network_drops: cumulative.stream.video_network_drops,
            host_processing_avg_ms: (cumulative.stream.host_processing_samples != 0).then(|| {
                ratio(
                    cumulative.stream.host_processing_total_us as f64 / 1000.,
                    cumulative.stream.host_processing_samples as f64,
                )
            }),
            video_codec: None,
            reconnects,
            frame_assembly_avg_ms: (cumulative.stream.video_assembled > 0).then(|| {
                ratio(
                    cumulative.stream.video_assembly_total_us as f64 / 1000.,
                    cumulative.stream.video_assembled as f64,
                )
            }),
            interval_frame_assembly_avg_ms: (assembled > 0)
                .then(|| ratio(assembly_us as f64 / 1000., assembled as f64)),
            fec_repair_avg_us: (cumulative.stream.video_fec_repaired > 0).then(|| {
                ratio(
                    cumulative.stream.video_fec_total_us as f64,
                    cumulative.stream.video_fec_repaired as f64,
                )
            }),
            video_receive_buffer_bytes: totals.stream.video_receive_buffer,
            interval_video_receive_cpu_percent: (totals.stream.video_receive_cpu_us > 0
                && interval > 0.)
                .then(|| receive_cpu_us as f64 / 10_000. / interval),
        };
        self.previous = totals;
        self.previous_elapsed = elapsed;
        result
    }
}

impl Sample {
    pub fn finish_at(&mut self, elapsed: Duration) {
        self.elapsed_s = self.elapsed_s.max(elapsed.as_secs_f64());
        self.video_received_fps = ratio(self.video_received as f64, self.elapsed_s);
        self.video_present_submissions_fps =
            ratio(self.video_present_submissions as f64, self.elapsed_s);
        self.video_presented_fps = self
            .video_presented
            .map(|count| ratio(count as f64, self.elapsed_s));
    }

    pub fn overlay_text(&self, profile: Profile, recording: bool) -> String {
        let displayed = self
            .interval_video_presented_fps
            .map_or_else(|| "N/A".to_owned(), |rate| format!("{rate:.1}"));
        let audio = self
            .audio_buffer_ms
            .map_or_else(|| "N/A".to_owned(), |ms| format!("{ms:.1} ms"));
        let value = |measurement: Option<f64>| {
            measurement.map_or_else(|| "N/A".to_owned(), |ms| format!("{ms:.1} ms"))
        };
        let rtt = value(self.control_rtt_ms);
        let jitter = value(self.control_jitter_ms);
        let host = value(self.host_processing_avg_ms);
        let assembly = self
            .interval_frame_assembly_avg_ms
            .map_or_else(|| "N/A".to_owned(), |ms| format!("{ms:.2} ms"));
        let receive_cpu = self
            .interval_video_receive_cpu_percent
            .map_or_else(|| "N/A".to_owned(), |percent| format!("{percent:.1}%"));
        let loss = self
            .interval_video_packet_loss_percent
            .map_or_else(|| "N/A".to_owned(), |p| format!("{p:.2}%"));
        let host_bitrate = self.host_bitrate_mbps.map_or_else(String::new, |mbps| {
            format!("\nHost bitrate: {mbps:.1} Mbit/s")
        });
        let latency = match (
            self.interval_input_to_frame_avg_ms,
            self.interval_input_to_submit_avg_ms,
        ) {
            (Some(frame), Some(submit)) => {
                format!("\nInput → frame / submit: {frame:.1} / {submit:.1} ms")
            }
            _ => match self.input_to_frame_last_ms {
                Some(last) => format!("\nInput → frame (last): {last:.1} ms"),
                None => String::new(),
            },
        };
        let codec = match self.video_codec {
            Some(VideoCodec::Hevc) => "HEVC",
            Some(VideoCodec::Av1) => "AV1",
            Some(VideoCodec::H264) => "H.264",
            None if profile.hevc => "HEVC",
            None => "H.264",
        };
        format!(
            "Rustylight  {}x{} @ {} FPS  {codec}\nReceive / submit / display: {:.1} / {:.1} / {displayed}\nVideo payload: {:.2} Mbit/s{host_bitrate}\nPacket loss: {loss}  FEC repaired: {}\nRTT / jitter: {rtt} / {jitter}\nHost processing: {host}{latency}\nFrame assembly: {assembly}  receive thread CPU: {receive_cpu}\nDecode API / queue: {:.3} / {:.3} ms\nFrame queue avg / max: {:.3} / {:.3} ms\nDrops network / video / decoder / audio: {} / {} / {} / {}\nAudio buffer: {audio}\nReconnects: {}\nMetrics file: {}",
            profile.width,
            profile.height,
            profile.fps,
            self.interval_video_received_fps,
            self.interval_video_present_submissions_fps,
            self.video_payload_mbps,
            self.video_fec_repaired,
            self.interval_decode_and_submit_avg_ms,
            self.interval_video_decode_queue_avg_ms,
            self.interval_video_queue_avg_ms,
            self.video_queue_max_ms,
            self.video_network_drops,
            self.video_queue_drops,
            self.video_decode_queue_drops,
            self.audio_queue_drops,
            self.reconnects,
            if recording { "recording" } else { "off" },
        )
    }
}

pub struct Recorder {
    path: PathBuf,
    file: BufWriter<File>,
    started: Instant,
    finished: bool,
}

#[derive(Serialize)]
struct MetricsRecord<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(flatten)]
    sample: &'a Sample,
}

/// Session reports kept in the folder; older ones are removed when a new session starts.
const KEPT_REPORTS: usize = 30;

/// Keep the newest `keep` reports (names start with the Unix time) besides `current`.
fn prune_reports(directory: &Path, current: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let mut reports: Vec<(u64, PathBuf)> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path != current)
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?;
            let seconds = name
                .strip_prefix("rustylight-")?
                .strip_suffix(".jsonl")?
                .split('-')
                .next()?
                .parse()
                .ok()?;
            Some((seconds, path))
        })
        .collect();
    reports.sort();
    let excess = reports.len().saturating_sub(keep.saturating_sub(1));
    for (_, path) in reports.into_iter().take(excess) {
        if let Err(error) = std::fs::remove_file(&path) {
            eprintln!(
                "Old metrics report not removed: {}: {error}",
                path.display()
            );
        }
    }
}

impl Recorder {
    pub fn create_in(directory: &Path, profile: Profile, options: StreamOptions) -> Result<Self> {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .context("Системное время раньше начала Unix")?;
        Self::create_at(directory, profile, options, timestamp)
    }

    fn create_at(
        directory: &Path,
        profile: Profile,
        options: StreamOptions,
        timestamp: Duration,
    ) -> Result<Self> {
        std::fs::create_dir_all(directory).context("Не удалось создать папку отчётов")?;
        let mut report = None;
        for suffix in 0..1024 {
            let name = format!(
                "rustylight-{}-{}-{suffix}.jsonl",
                timestamp.as_secs(),
                std::process::id()
            );
            let path = directory.join(name);
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(&path) {
                Ok(file) => {
                    report = Some((path, file));
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error).context("Не удалось открыть файл метрик"),
            }
        }
        let (path, file) = report.context("Не удалось выбрать свободное имя файла метрик")?;
        prune_reports(directory, &path, KEPT_REPORTS);
        let mut recorder = Self {
            path,
            file: BufWriter::new(file),
            started: Instant::now(),
            finished: false,
        };
        recorder.write_record(&serde_json::json!({
            "type": "header",
            "schema_version": 1,
            "client_version": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "started_unix_ms": timestamp.as_millis(),
            "elapsed_origin": "Diagnostic creation, including connection setup. The stream_started event marks the beginning of playback.",
            "profile": profile,
            "requested_video": {"hdr": options.hdr, "chroma_444": options.chroma_444},
            "metric_definitions": {
                "video_received_fps": "Session-average complete compressed frames dequeued per second, including connection setup and reconnect downtime.",
                "video_present_submissions_fps": "Session-average render submissions per second; a submission does not establish a displayed frame.",
                "video_presented_fps": "Native presentation callbacks per second; null when the platform cannot confirm presentation.",
                "interval_fields": "Values prefixed interval_ cover the elapsed time since the preceding sample.",
                "decode_and_submit_avg_ms": "Wall time per decoder call, measured on the thread that calls the native decoder. It includes synchronous work and excludes decoder queue wait and asynchronous presentation.",
                "video_queue_avg_ms": "Time between completion of frame reassembly and dequeuing by the viewer, averaged over dequeued frames.",
                "video_queue_max_ms": "Maximum queue wait observed in the session.",
                "video_payload_mbps": "Complete compressed video payload during the sample interval; excludes transport, encryption and FEC overhead.",
                "video_queue_drops": "Application queue overflow and dependent frames suppressed until a key frame; does not measure network packet loss.",
                "video_decode_queue_drops": "Access units discarded by the decoder queue, including dependent units discarded during keyframe recovery.",
                "video_decode_queue_avg_ms": "Time spent waiting for the decoder worker, per processed access unit.",
                "audio_buffer_ms": "Decoded PCM (all channels) queued to the audio device, excluding device output latency."
            }
        }))?;
        Ok(recorder)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// How long the session took to start: from the report's beginning, before the host was
    /// asked, to the stream, and to its first frame at the decoder.
    pub fn startup(&mut self, to_stream_ms: u128, to_first_frame_ms: u128) -> Result<()> {
        self.write_record(&serde_json::json!({
            "type": "startup",
            "to_stream_ms": to_stream_ms,
            "to_first_frame_ms": to_first_frame_ms,
        }))
    }

    /// The computer the session runs on, by its id. The launcher reads this record to
    /// send the report to that computer.
    pub fn host(&mut self, id: &str) -> Result<()> {
        self.write_record(&serde_json::json!({"type": "host", "host_id": id}))
    }

    pub fn origin(&self) -> Instant {
        self.started
    }

    fn write_record(&mut self, record: &impl Serialize) -> Result<()> {
        ensure!(!self.finished, "Файл метрик уже завершён");
        serde_json::to_writer(&mut self.file, record).context("Не удалось записать метрики")?;
        self.file
            .write_all(b"\n")
            .context("Не удалось записать метрики")?;
        self.file.flush().context("Не удалось сохранить метрики")?;
        Ok(())
    }

    pub fn sample(&mut self, sample: &Sample) -> Result<()> {
        self.write_record(&MetricsRecord {
            kind: "sample",
            sample,
        })
    }

    pub fn event(&mut self, kind: &str) -> Result<()> {
        if !matches!(
            kind,
            "starting"
                | "stream_started"
                | "reconnecting"
                | "resumed"
                | "session_moved"
                | "host_ended"
                | "decoder_reopened"
                | "error"
                | "stopped"
        ) {
            bail!("Неизвестный тип события диагностики");
        }
        self.write_record(&serde_json::json!({
            "type": "event",
            "event": kind,
            "elapsed_s": self.started.elapsed().as_secs_f64()
        }))
    }

    pub fn finish(&mut self, sample: &Sample) -> Result<()> {
        if self.finished {
            return Ok(());
        }
        self.write_record(&MetricsRecord {
            kind: "summary",
            sample,
        })?;
        self.file
            .get_ref()
            .sync_data()
            .context("Не удалось завершить файл метрик")?;
        self.finished = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn totals(received: u64, submitted: u64, presented: Option<u64>, queue_us: u64) -> Totals {
        Totals {
            received,
            submitted,
            presented,
            video_bytes: received * 10_000,
            decode_time: Duration::from_micros(received * 100),
            decode_wait: Duration::ZERO,
            decode_samples: received,
            decoder_queue_drops: 0,
            stream: StreamMetrics {
                video_complete: received,
                video_dequeued: received,
                video_queue_total_us: queue_us,
                video_queue_max_us: 2000,
                ..StreamMetrics::default()
            },
        }
    }

    #[test]
    fn interval_rates_and_queue_delay_do_not_use_session_averages() {
        let mut sampler = Sampler::new();
        sampler.sample(
            Duration::from_secs(1),
            totals(60, 59, Some(58), 60_000),
            0,
            40.,
        );
        let sample = sampler.sample(
            Duration::from_secs(2),
            totals(90, 88, Some(86), 120_000),
            0,
            20.,
        );
        assert_eq!(sample.video_received_fps, 45.);
        assert_eq!(sample.interval_video_received_fps, 30.);
        assert_eq!(sample.interval_video_presented_fps, Some(28.));
        assert_eq!(sample.interval_video_queue_avg_ms, 2.);
        assert_eq!(sample.video_queue_avg_ms, 120. / 90.);
        assert_eq!(sample.video_payload_mbps, 2.4);
    }

    #[test]
    fn decoder_averages_exclude_frames_dropped_before_decoding() {
        let mut sampler = Sampler::new();
        let mut sample_totals = totals(120, 60, Some(60), 0);
        sample_totals.decode_samples = 60;
        sample_totals.decoder_queue_drops = 60;
        sample_totals.decode_time = Duration::from_millis(120);
        sample_totals.decode_wait = Duration::from_millis(60);
        let sample = sampler.sample(Duration::from_secs(1), sample_totals, 0, 0.);
        assert_eq!(sample.interval_decode_and_submit_avg_ms, 2.);
        assert_eq!(sample.interval_video_decode_queue_avg_ms, 1.);
        assert_eq!(sample.video_decode_queue_drops, 60);
    }

    #[test]
    fn reconnect_preserves_session_totals_without_spiking_the_next_interval() {
        let mut sampler = Sampler::new();
        sampler.sample(
            Duration::from_secs(1),
            totals(60, 60, Some(60), 60_000),
            0,
            0.,
        );
        sampler.reset_connection();
        let sample = sampler.sample(
            Duration::from_secs(4),
            totals(30, 29, Some(28), 30_000),
            1,
            0.,
        );
        assert_eq!(sample.video_received, 90);
        assert_eq!(sample.video_received_fps, 22.5);
        assert_eq!(sample.interval_video_received_fps, 10.);
        assert_eq!(sample.video_presented, Some(88));
        assert_eq!(sample.video_dequeued, 90);
        assert_eq!(sample.reconnects, 1);
    }

    #[test]
    fn leaving_during_recovery_preserves_counts_and_includes_the_outage() {
        let mut sampler = Sampler::new();
        sampler.sample(
            Duration::from_secs(1),
            totals(60, 60, Some(59), 60_000),
            0,
            0.,
        );
        sampler.reset_connection();
        let empty = Totals {
            presented: Some(0),
            ..Totals::default()
        };
        sampler.sample(Duration::from_secs(2), empty, 1, 0.);
        let final_sample = sampler.sample(Duration::from_secs(3), empty, 1, 0.);
        assert_eq!(final_sample.video_received, 60);
        assert_eq!(final_sample.video_presented, Some(59));
        assert_eq!(final_sample.video_received_fps, 20.);
        assert_eq!(final_sample.interval_video_received_fps, 0.);
        assert_eq!(final_sample.elapsed_s, 3.);
        let mut timeout = final_sample;
        timeout.finish_at(Duration::from_secs(60));
        assert_eq!(timeout.video_received, 60);
        assert_eq!(timeout.video_received_fps, 1.);
        assert_eq!(timeout.elapsed_s, 60.);
    }

    #[test]
    fn unavailable_presentation_is_null_and_empty_samples_remain_finite() {
        let mut sampler = Sampler::new();
        let sample = sampler.sample(Duration::ZERO, Totals::default(), 0, f64::NAN);
        let json = serde_json::to_value(&sample).unwrap();
        assert!(json["video_presented_fps"].is_null());
        assert!(json["audio_buffer_ms"].is_null());
        assert_eq!(json["video_received_fps"], 0.);
        assert!(
            sample
                .overlay_text(Profile::default(), false)
                .contains("N/A")
        );
        assert!(
            sample
                .overlay_text(Profile::default(), true)
                .contains("recording")
        );
    }

    #[test]
    fn report_creation_never_overwrites_an_existing_session() {
        let folder = tempfile::tempdir().unwrap();
        let mut first = Recorder::create_at(
            folder.path(),
            Profile::default(),
            StreamOptions::default(),
            Duration::from_secs(42),
        )
        .unwrap();
        first.event("starting").unwrap();
        let original = std::fs::read(first.path()).unwrap();
        let second = Recorder::create_at(
            folder.path(),
            Profile::default(),
            StreamOptions::default(),
            Duration::from_secs(42),
        )
        .unwrap();
        assert_ne!(first.path(), second.path());
        assert_eq!(std::fs::read(first.path()).unwrap(), original);
    }

    #[test]
    fn only_the_newest_reports_are_kept() {
        let folder = tempfile::tempdir().unwrap();
        for seconds in 1..=5 {
            std::fs::write(
                folder
                    .path()
                    .join(format!("rustylight-{seconds}-9-0.jsonl")),
                b"{}",
            )
            .unwrap();
        }
        std::fs::write(folder.path().join("viewer-last.log"), b"kept").unwrap();
        let current = Recorder::create_at(
            folder.path(),
            Profile::default(),
            StreamOptions::default(),
            Duration::from_secs(6),
        )
        .unwrap();
        prune_reports(folder.path(), current.path(), 3);
        let mut names: Vec<String> = std::fs::read_dir(folder.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "rustylight-4-9-0.jsonl",
                "rustylight-5-9-0.jsonl",
                current.path().file_name().unwrap().to_str().unwrap(),
                "viewer-last.log",
            ]
        );
    }

    #[test]
    fn report_has_parseable_metadata_samples_and_summary_without_raw_events() {
        let folder = tempfile::tempdir().unwrap();
        let options = StreamOptions {
            hdr: true,
            ..Default::default()
        };
        let mut recorder = Recorder::create_in(folder.path(), Profile::gaming(), options).unwrap();
        recorder.event("starting").unwrap();
        assert!(recorder.event("server token=private").is_err());
        recorder.sample(&Sample::default()).unwrap();
        recorder.finish(&Sample::default()).unwrap();
        recorder.finish(&Sample::default()).unwrap();
        let contents = std::fs::read_to_string(recorder.path()).unwrap();
        let records: Vec<serde_json::Value> = contents
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(records.len(), 4);
        assert_eq!(records[0]["type"], "header");
        assert_eq!(records[0]["schema_version"], 1);
        assert_eq!(records[0]["profile"]["fps"], 120);
        assert_eq!(records[0]["requested_video"]["hdr"], true);
        assert_eq!(records[0]["requested_video"]["chroma_444"], false);
        assert_eq!(records[1]["event"], "starting");
        assert_eq!(records[2]["type"], "sample");
        assert_eq!(records[3]["type"], "summary");
        assert!(!contents.contains("token=private"));
        for forbidden in [
            "certificate",
            "uniqueid",
            "hostname",
            "private_key",
            "app_id",
        ] {
            assert!(!records[0].as_object().unwrap().contains_key(forbidden));
        }
    }
}
