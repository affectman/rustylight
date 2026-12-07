//! What a decoder error means for the stream. One corrupt frame is normal after packet loss and
//! costs a keyframe; a lost decoding session is rebuilt on the next keyframe; a lost device needs
//! the whole decoder reopened. Only repeated failures end the session.
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The frame could not be decoded; drop it and wait for a keyframe.
    Frame,
    /// The decoding session is gone (macOS); rebuild it on the next keyframe.
    Session,
    /// The GPU, the swap chain or the renderer is gone; reopen the decoder.
    Device,
}

impl Fault {
    /// The native layer names the class of its own status codes (`rl_fault_class`), so the
    /// VideoToolbox and DXGI constants stay in C++: 0 frame, 1 session, anything else device.
    pub fn from_class(class: i32) -> Self {
        match class {
            0 => Self::Frame,
            1 => Self::Session,
            _ => Self::Device,
        }
    }
}

/// What the player does about the decoder after a frame or once per loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    Ok,
    /// Ask the host for a keyframe; the decoder drops frames until one arrives.
    RequestIdr,
    /// Close and open the decoder again, then ask for a keyframe.
    Reopen(String),
}

/// Recent frame faults. Many in a short time mean the decoder itself is broken.
#[derive(Default)]
pub struct FrameFaults {
    recent: VecDeque<Instant>,
}

impl FrameFaults {
    const WINDOW: Duration = Duration::from_secs(10);
    const LIMIT: usize = 8;

    /// Records a fault; true when the decoder should be reopened instead.
    pub fn record(&mut self, now: Instant) -> bool {
        self.recent.push_back(now);
        while self
            .recent
            .front()
            .is_some_and(|&at| now.saturating_duration_since(at) > Self::WINDOW)
        {
            self.recent.pop_front();
        }
        if self.recent.len() > Self::LIMIT {
            self.recent.clear();
            return true;
        }
        false
    }
}

/// Decoder reopens: a few per minute are recovery, more mean the stream cannot be shown.
#[derive(Default)]
pub struct Reopens {
    recent: VecDeque<Instant>,
}

impl Reopens {
    const WINDOW: Duration = Duration::from_secs(60);
    const LIMIT: usize = 3;

    pub fn allow(&mut self, now: Instant) -> bool {
        while self
            .recent
            .front()
            .is_some_and(|&at| now.saturating_duration_since(at) > Self::WINDOW)
        {
            self.recent.pop_front();
        }
        if self.recent.len() >= Self::LIMIT {
            return false;
        }
        self.recent.push_back(now);
        true
    }
}

/// While waiting for a keyframe after a fault, the request is repeated in case the first one
/// was lost or the host was busy.
pub(super) const KEYFRAME_RETRY: Duration = Duration::from_millis(250);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_from_the_native_layer() {
        assert_eq!(Fault::from_class(0), Fault::Frame);
        assert_eq!(Fault::from_class(1), Fault::Session);
        assert_eq!(Fault::from_class(2), Fault::Device);
        assert_eq!(Fault::from_class(-5), Fault::Device);
    }

    #[test]
    fn frame_faults_escalate_only_when_they_pile_up() {
        let mut faults = FrameFaults::default();
        let start = Instant::now();
        for second in 0..8 {
            assert!(!faults.record(start + Duration::from_secs(second)));
        }
        assert!(
            faults.record(start + Duration::from_secs(8)),
            "nine in ten seconds"
        );
        // Spread out, they never escalate.
        let mut spread = FrameFaults::default();
        for step in 0..40 {
            assert!(!spread.record(start + Duration::from_secs(2 * step)));
        }
    }

    #[test]
    fn reopens_are_limited_per_minute() {
        let mut reopens = Reopens::default();
        let start = Instant::now();
        assert!(reopens.allow(start));
        assert!(reopens.allow(start + Duration::from_secs(1)));
        assert!(reopens.allow(start + Duration::from_secs(2)));
        assert!(!reopens.allow(start + Duration::from_secs(3)));
        assert!(reopens.allow(start + Duration::from_secs(62)));
    }
}
