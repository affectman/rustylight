//! A warning over the stream when the network is the reason the picture suffers, as Moonlight
//! shows one: packet loss the host had to repair or could not, or a long round trip.
use rustylight_app::StreamMetrics;
use std::collections::VecDeque;

/// Lost video packets in one second above this share make the second bad.
const LOSS: f64 = 0.03;
/// A control round trip above this makes the second bad.
const RTT_US: u64 = 150_000;
/// Fewer packets than this in a second say too little about loss.
const MIN_PACKETS: u64 = 100;

#[derive(Default)]
pub struct ConnectionWatch {
    last: Option<StreamMetrics>,
    /// The last three seconds: whether each was bad.
    recent: VecDeque<bool>,
}

impl ConnectionWatch {
    /// One second's metrics; the warning to show while the connection is poor.
    pub fn second(&mut self, now: StreamMetrics) -> Option<String> {
        let last = self.last.replace(now);
        let last = last?;
        let expected = now
            .video_packets_expected
            .saturating_sub(last.video_packets_expected);
        let received = now
            .video_packets_received
            .saturating_sub(last.video_packets_received);
        let loss = if expected >= MIN_PACKETS {
            expected.saturating_sub(received) as f64 / expected as f64
        } else {
            0.
        };
        let rtt = now.control_rtt_us.unwrap_or(0);
        self.recent.push_back(loss > LOSS || rtt > RTT_US);
        if self.recent.len() > 3 {
            self.recent.pop_front();
        }
        // Two bad seconds of three: one burst is not worth a warning.
        (self.recent.iter().filter(|bad| **bad).count() >= 2).then(|| {
            format!(
                "Плохое соединение: потери {:.1} %, задержка {} мс",
                loss * 100.,
                rtt / 1000
            )
        })
    }

    /// A new connection starts its own counters.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(expected: u64, received: u64, rtt_ms: u64) -> StreamMetrics {
        StreamMetrics {
            video_packets_expected: expected,
            video_packets_received: received,
            control_rtt_us: Some(rtt_ms * 1000),
            ..StreamMetrics::default()
        }
    }

    #[test]
    fn warns_after_two_poor_seconds_of_three_and_clears_when_it_recovers() {
        let mut watch = ConnectionWatch::default();
        assert_eq!(watch.second(at(0, 0, 10)), None);
        // 10 % loss once: no warning yet.
        assert_eq!(watch.second(at(1000, 900, 10)), None);
        let warning = watch.second(at(2000, 1800, 10)).expect("two bad seconds");
        assert_eq!(warning, "Плохое соединение: потери 10.0 %, задержка 10 мс");
        // A long round trip counts too, without loss.
        assert!(watch.second(at(3000, 3000, 200)).is_some());
        // One good second is not enough to call it over; the next one clears it.
        assert!(watch.second(at(4000, 4000, 10)).is_some());
        assert_eq!(watch.second(at(5000, 5000, 10)), None);
    }

    #[test]
    fn a_trickle_of_packets_says_nothing_about_loss() {
        let mut watch = ConnectionWatch::default();
        watch.second(at(0, 0, 10));
        for second in 1..5 {
            assert_eq!(watch.second(at(second * 50, second * 25, 10)), None);
        }
    }
}
