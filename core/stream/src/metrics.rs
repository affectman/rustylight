use serde::Serialize;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

/// Decode times kept between two network reports. A report goes out every half second, so
/// this holds four of them at 480 frames per second.
const DECODE_TIMES: usize = 1024;

/// Cumulative counters for one connection; they restart on resume.
#[derive(Clone, Copy, Default, Debug, Serialize)]
pub struct StreamMetrics {
    /// Complete access units produced by reassembly, before the bounded application queue.
    pub video_complete: u64,
    /// Units handed to the application, before decode.
    pub video_dequeued: u64,
    /// From a complete unit being enqueued until the application's poll retrieves it.
    pub video_queue_total_us: u64,
    pub video_queue_max_us: u64,
    /// Queue overflow and dependent units suppressed until the next random-access picture.
    pub video_queue_drops: u64,
    /// Opus packets discarded at this same queue.
    pub audio_queue_drops: u64,
    pub control_rtt_us: Option<u64>,
    pub control_jitter_us: Option<u64>,
    pub video_network_drops: u64,
    pub host_processing_total_us: u64,
    pub host_processing_samples: u64,
    /// Video packets the RTP sequence numbers announced, and those received.
    pub video_packets_expected: u64,
    pub video_packets_received: u64,
    /// FEC blocks completed with parity in place of a lost data packet.
    pub video_fec_repaired: u64,
    /// Rustyshine adaptive bitrate: the host's current target.
    pub host_bitrate_kbps: Option<u64>,
    /// Rustyshine latency probes: input sent until the first changed frame arrived.
    pub latency_samples: u64,
    pub latency_total_us: u64,
    pub latency_last_us: Option<u64>,
    /// Frames reassembled, and the sum of their first packet until the frame was complete.
    pub video_assembled: u64,
    pub video_assembly_total_us: u64,
    /// Time spent rebuilding lost video packets from FEC parity.
    pub video_fec_total_us: u64,
    /// The video socket's receive buffer as the system set it (Linux and Android report twice
    /// the size they give, and cap it at `net.core.rmem_max`).
    pub video_receive_buffer: Option<u64>,
    /// CPU time of the thread that receives and reassembles video.
    pub video_receive_cpu_us: u64,
    /// Frames the application's decoder produced for display, and those it or the display
    /// path discarded ([`DecoderReport`]). `None` while the application reports nothing.
    pub decoder_decoded: Option<u64>,
    pub decoder_dropped: Option<u64>,
}

/// Where the application tells the stream what its decoder did, so the host can tell a client
/// that cannot keep up from a network that loses packets. Take it with
/// [`crate::Stream::decoder_report`]; it is cheap to clone and to call for every frame.
#[derive(Clone)]
pub struct DecoderReport(pub(crate) Arc<Counters>);

impl DecoderReport {
    /// Frames that came out of the decoder for display.
    pub fn decoded(&self, frames: u64) {
        self.0.decoder.reporting.store(true, Relaxed);
        self.0.decoder.decoded.fetch_add(frames, Relaxed);
    }

    /// Frames the decoder or the display path discarded: a full decoder queue, a frame
    /// replaced before it was shown, a decode error.
    pub fn dropped(&self, frames: u64) {
        self.0.decoder.reporting.store(true, Relaxed);
        self.0.decoder.dropped.fetch_add(frames, Relaxed);
    }

    /// How long one frame took in the decoder. Optional: the host sees decode times only
    /// from applications that measure them.
    pub fn decode_time(&self, elapsed: Duration) {
        let us = elapsed.as_micros().min(u128::from(u32::MAX)) as u32;
        let mut times = self
            .0
            .decoder
            .times
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if times.len() < DECODE_TIMES {
            times.push(us);
        }
    }
}

/// What the application's decoder reported.
#[derive(Default)]
pub(crate) struct DecoderCounters {
    /// Set by the first report: an application that never reports is told apart from a
    /// decoder that did nothing.
    reporting: AtomicBool,
    decoded: AtomicU64,
    dropped: AtomicU64,
    /// Decode times in microseconds since the last network report.
    times: Mutex<Vec<u32>>,
}

/// The decoder totals for a network report: decoded and dropped frames so far, and the 95th
/// percentile of the decode times since the previous report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DecoderTotals {
    pub decoded: u64,
    pub dropped: u64,
    pub decode_p95_us: Option<u32>,
}

#[derive(Default)]
pub(crate) struct Counters {
    pub video_complete: AtomicU64,
    pub video_queue_drops: AtomicU64,
    pub audio_queue_drops: AtomicU64,
    control_rtt_us: AtomicU64,
    control_jitter_us: AtomicU64,
    pub video_network_drops: AtomicU64,
    pub host_processing_total_us: AtomicU64,
    pub host_processing_samples: AtomicU64,
    pub video_packets_expected: AtomicU64,
    pub video_packets_received: AtomicU64,
    pub video_fec_repaired: AtomicU64,
    pub host_bitrate_kbps: AtomicU64,
    pub video_assembled: AtomicU64,
    pub video_assembly_total_us: AtomicU64,
    pub video_fec_total_us: AtomicU64,
    pub video_receive_buffer: AtomicU64,
    pub video_receive_cpu_us: AtomicU64,
    latency_samples: AtomicU64,
    latency_total_us: AtomicU64,
    latency_last_us: AtomicU64,
    dequeued: AtomicU64,
    total_us: AtomicU64,
    max_us: AtomicU64,
    pub(crate) decoder: DecoderCounters,
}

impl Counters {
    /// What the decoder reported, for a network report: the totals, and the decode times
    /// since the previous call, which this takes. `None` while the application reports nothing.
    pub(crate) fn take_decoder(&self) -> Option<DecoderTotals> {
        let decoder = &self.decoder;
        if !decoder.reporting.load(Relaxed) {
            return None;
        }
        let mut times =
            std::mem::take(&mut *decoder.times.lock().unwrap_or_else(|e| e.into_inner()));
        let rank = (95 * times.len()).div_ceil(100).checked_sub(1);
        let decode_p95_us = rank.map(|rank| *times.select_nth_unstable(rank).1);
        Some(DecoderTotals {
            decoded: decoder.decoded.load(Relaxed),
            dropped: decoder.dropped.load(Relaxed),
            decode_p95_us,
        })
    }

    pub fn control_ack(&self, elapsed: Duration) {
        let sample = elapsed.as_micros().clamp(1, u128::from(u64::MAX)) as u64;
        let current = self.control_rtt_us.load(Relaxed);
        if current == 0 {
            self.control_rtt_us.store(sample, Relaxed);
            return;
        }
        let jitter = self.control_jitter_us.load(Relaxed);
        self.control_jitter_us
            .store(jitter - jitter / 4 + current.abs_diff(sample) / 4, Relaxed);
        self.control_rtt_us
            .store(current - current / 8 + sample / 8, Relaxed);
    }
    pub fn latency(&self, us: u32) {
        self.latency_samples.fetch_add(1, Relaxed);
        self.latency_total_us.fetch_add(u64::from(us), Relaxed);
        self.latency_last_us.store(u64::from(us), Relaxed);
    }
    pub fn dequeue(&self, age: Duration) {
        let us = age.as_micros().min(u128::from(u64::MAX)) as u64;
        self.total_us.fetch_add(us, Relaxed);
        self.max_us.fetch_max(us, Relaxed);
        self.dequeued.fetch_add(1, Relaxed);
    }

    pub fn snapshot(&self) -> StreamMetrics {
        let rtt = self.control_rtt_us.load(Relaxed);
        StreamMetrics {
            video_complete: self.video_complete.load(Relaxed),
            video_dequeued: self.dequeued.load(Relaxed),
            video_queue_total_us: self.total_us.load(Relaxed),
            video_queue_max_us: self.max_us.load(Relaxed),
            video_queue_drops: self.video_queue_drops.load(Relaxed),
            audio_queue_drops: self.audio_queue_drops.load(Relaxed),
            control_rtt_us: (rtt > 0).then_some(rtt),
            control_jitter_us: (rtt > 0).then(|| self.control_jitter_us.load(Relaxed)),
            video_network_drops: self.video_network_drops.load(Relaxed),
            host_processing_total_us: self.host_processing_total_us.load(Relaxed),
            host_processing_samples: self.host_processing_samples.load(Relaxed),
            video_packets_expected: self.video_packets_expected.load(Relaxed),
            video_packets_received: self.video_packets_received.load(Relaxed),
            video_fec_repaired: self.video_fec_repaired.load(Relaxed),
            host_bitrate_kbps: Some(self.host_bitrate_kbps.load(Relaxed)).filter(|&v| v > 0),
            latency_samples: self.latency_samples.load(Relaxed),
            latency_total_us: self.latency_total_us.load(Relaxed),
            latency_last_us: (self.latency_samples.load(Relaxed) > 0)
                .then(|| self.latency_last_us.load(Relaxed)),
            video_assembled: self.video_assembled.load(Relaxed),
            video_assembly_total_us: self.video_assembly_total_us.load(Relaxed),
            video_fec_total_us: self.video_fec_total_us.load(Relaxed),
            video_receive_buffer: Some(self.video_receive_buffer.load(Relaxed)).filter(|&v| v > 0),
            video_receive_cpu_us: self.video_receive_cpu_us.load(Relaxed),
            decoder_decoded: self
                .decoder
                .reporting
                .load(Relaxed)
                .then(|| self.decoder.decoded.load(Relaxed)),
            decoder_dropped: self
                .decoder
                .reporting
                .load(Relaxed)
                .then(|| self.decoder.dropped.load(Relaxed)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queue_time_uses_only_dequeued_video_units() {
        let counters = Counters::default();
        counters.video_complete.fetch_add(3, Relaxed);
        counters.video_queue_drops.fetch_add(1, Relaxed);
        counters.audio_queue_drops.fetch_add(5, Relaxed);
        counters.dequeue(Duration::from_micros(9));
        counters.dequeue(Duration::from_micros(3));
        let s = counters.snapshot();
        assert_eq!(
            (
                s.video_complete,
                s.video_dequeued,
                s.video_queue_drops,
                s.audio_queue_drops
            ),
            (3, 2, 1, 5)
        );
        assert_eq!((s.video_queue_total_us, s.video_queue_max_us), (12, 9));
    }

    #[test]
    fn decoder_reports_are_totals_with_the_decode_times_of_one_interval() {
        let counters = Arc::new(Counters::default());
        // An application that reports nothing is not a decoder that did nothing.
        assert_eq!(counters.take_decoder(), None);
        assert_eq!(counters.snapshot().decoder_decoded, None);
        let report = DecoderReport(counters.clone());
        for ms in 1..=20 {
            report.decoded(1);
            report.decode_time(Duration::from_millis(ms));
        }
        report.dropped(3);
        let totals = counters.take_decoder().unwrap();
        assert_eq!((totals.decoded, totals.dropped), (20, 3));
        assert_eq!(totals.decode_p95_us, Some(19_000));
        // The times belong to one interval; the totals keep counting.
        report.decoded(1);
        assert_eq!(
            counters.take_decoder(),
            Some(DecoderTotals {
                decoded: 21,
                dropped: 3,
                decode_p95_us: None,
            })
        );
        let s = counters.snapshot();
        assert_eq!((s.decoder_decoded, s.decoder_dropped), (Some(21), Some(3)));
    }
}
