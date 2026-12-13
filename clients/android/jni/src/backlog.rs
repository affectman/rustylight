//! Video frames that wait for a free decoder input.

use std::collections::VecDeque;

/// Frames the decoder had no free input for when they arrived, oldest first.
///
/// A pause on the network delivers its frames together. A Wi-Fi radio that leaves its channel
/// for a tenth of a second, to scan or to listen for its neighbours, comes back with six
/// frames of a 60 FPS stream at once. The decoder takes a few of them, and the rest used to be
/// thrown away with a keyframe asked in their place: frames lost until it came and megabytes
/// of keyframe for every pause, once a second on a television whose radio does this. They
/// wait here instead and follow in order as the decoder frees its inputs.
///
/// A decoder that stays further behind than [`Backlog::new`] allows is not catching up: all
/// that waits is given up and the stream starts again from a keyframe, as it did before.
pub(crate) struct Backlog {
    frames: VecDeque<Vec<u8>>,
    limit: usize,
}

impl Backlog {
    /// Room for an eighth of a second of the stream, the pause this is for, and never fewer
    /// than four frames or more than sixteen.
    pub(crate) fn new(fps: i32) -> Self {
        let limit = usize::try_from(fps / 8).unwrap_or(0).clamp(4, 16);
        Self {
            frames: VecDeque::with_capacity(limit),
            limit,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Keeps the frame for later. When there is no room, everything that waits is given up:
    /// `Err` holds how many frames that was, this one included.
    pub(crate) fn hold(&mut self, frame: Vec<u8>) -> Result<(), u64> {
        if self.frames.len() < self.limit {
            self.frames.push_back(frame);
            return Ok(());
        }
        let lost = self.frames.len() as u64 + 1;
        self.frames.clear();
        Err(lost)
    }

    /// Offers the waiting frames oldest first until `submit` has no room for one.
    pub(crate) fn feed<E>(
        &mut self,
        mut submit: impl FnMut(&[u8]) -> Result<bool, E>,
    ) -> Result<(), E> {
        while let Some(frame) = self.frames.front() {
            if !submit(frame)? {
                break;
            }
            self.frames.pop_front();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(number: u8) -> Vec<u8> {
        vec![number; 3]
    }

    #[test]
    fn a_burst_waits_in_order_and_follows_as_the_decoder_frees_inputs() {
        let mut backlog = Backlog::new(60);
        for number in 1..=5 {
            assert_eq!(backlog.hold(frame(number)), Ok(()));
        }
        // The decoder frees two inputs, then three more.
        let mut taken = vec![];
        for free in [2, 3] {
            let mut room = free;
            backlog
                .feed(|bytes| -> Result<bool, ()> {
                    if room == 0 {
                        return Ok(false);
                    }
                    room -= 1;
                    taken.push(bytes[0]);
                    Ok(true)
                })
                .unwrap();
        }
        assert_eq!(taken, [1, 2, 3, 4, 5]);
        assert!(backlog.is_empty());
    }

    #[test]
    fn a_decoder_that_stays_behind_gives_up_everything_that_waits() {
        let mut backlog = Backlog::new(60);
        for number in 0..7 {
            assert_eq!(backlog.hold(frame(number)), Ok(()));
        }
        // The eighth frame of a 60 FPS stream finds no room: seven that waited and itself.
        assert_eq!(backlog.hold(frame(7)), Err(8));
        assert!(backlog.is_empty());
        // After the keyframe the next pause is taken again.
        assert_eq!(backlog.hold(frame(8)), Ok(()));
    }

    #[test]
    fn there_is_room_for_an_eighth_of_a_second_within_four_to_sixteen_frames() {
        let room = |fps| {
            let mut backlog = Backlog::new(fps);
            (0..).take_while(|_| backlog.hold(vec![]).is_ok()).count()
        };
        assert_eq!(room(60), 7);
        assert_eq!(room(120), 15);
        assert_eq!(room(30), 4);
        assert_eq!(room(240), 16);
        assert_eq!(room(1), 4);
    }

    #[test]
    fn a_frame_the_decoder_failed_on_stays_first() {
        let mut backlog = Backlog::new(60);
        backlog.hold(frame(1)).unwrap();
        backlog.hold(frame(2)).unwrap();
        assert_eq!(backlog.feed(|_| Err::<bool, _>("decoder")), Err("decoder"));
        let mut taken = vec![];
        backlog
            .feed(|bytes| -> Result<bool, ()> {
                taken.push(bytes[0]);
                Ok(true)
            })
            .unwrap();
        assert_eq!(taken, [1, 2]);
    }
}
