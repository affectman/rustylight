//! Test-only packet loss on the receiving side (`--features fault-injection`): video datagrams
//! are dropped before reassembly with a share in percent, so FEC repair and loss recovery can be
//! checked against a real host. A test sets it with [`set_video_loss`]; a viewer process takes
//! `RUSTYLIGHT_FAULT_LOSS`. Release builds never have it.
use std::sync::atomic::{AtomicU64, Ordering};

/// The share set by a test, in thousandths of a percent plus one; 0 = not set, use the
/// environment.
static VIDEO_LOSS: AtomicU64 = AtomicU64::new(0);

/// Drops this share (0–50 %) of the video packets of streams connected from now on.
pub fn set_video_loss(percent: f64) {
    let percent = percent.clamp(0.0, 50.0);
    VIDEO_LOSS.store((percent * 1000.0) as u64 + 1, Ordering::Relaxed);
}

fn video_loss() -> f64 {
    match VIDEO_LOSS.load(Ordering::Relaxed) {
        0 => std::env::var("RUSTYLIGHT_FAULT_LOSS")
            .ok()
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|percent| (0.0..=50.0).contains(percent))
            .unwrap_or(0.0),
        set => (set - 1) as f64 / 1000.0,
    }
}

pub(crate) struct Loss {
    /// Drop when a draw is below this, out of `u32::MAX`.
    threshold: u32,
    state: u64,
}

impl Loss {
    pub(crate) fn new(video: bool) -> Self {
        let percent = if video { video_loss() } else { 0.0 };
        if percent > 0.0 {
            eprintln!("Fault injection: dropping {percent} % of video packets");
        }
        Self {
            threshold: (f64::from(u32::MAX) * percent / 100.0) as u32,
            state: 0x5eed_1055,
        }
    }

    pub(crate) fn drop(&mut self) -> bool {
        if self.threshold == 0 {
            return false;
        }
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        (self.state as u32) < self.threshold
    }
}
