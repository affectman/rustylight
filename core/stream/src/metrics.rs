use serde::Serialize;
use std::{
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Duration,
};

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
}

impl Counters {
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
}
