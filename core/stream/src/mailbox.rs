//! Events from the stream's worker threads to its one consumer.
//!
//! Video and audio have their own bounded queues. Host feedback keeps only the latest value of
//! each kind and controller slot, so neither a burst of media nor a slow consumer can drop a
//! "stop vibrating", an LED colour or an HDR change: they replace an older value instead of
//! waiting for room. The end of the stream (an error or the host's termination) has its own slot.
use crate::{Event, HdrMode, HostCursor, HostDisplay, LatencySample, TriggerEffect};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, mpsc::RecvTimeoutError},
    time::{Duration, Instant},
};

/// Compressed video frames waiting for the consumer; more means the consumer is behind and the
/// video thread drops frames until a keyframe.
pub(crate) const VIDEO_QUEUE: usize = 8;
/// About 160 ms of 5 ms Opus packets; on overflow the oldest packet goes.
pub(crate) const AUDIO_QUEUE: usize = 32;
const LATENCY_QUEUE: usize = 32;
const SLOTS: usize = 16;

pub(crate) type EventWake = Box<dyn Fn() + Send + Sync>;
/// Takes video frames on the receiving thread instead of the queue; false when it is full.
pub(crate) type VideoSink = Box<dyn Fn(Vec<u8>) -> bool + Send + Sync>;
/// Takes audio packets on the receiving thread instead of the queue.
pub(crate) type AudioSink = Box<dyn Fn(Vec<u8>) + Send + Sync>;

/// Why a frame was not queued.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    Full,
    Closed,
}

#[derive(Default)]
struct State {
    producers: usize,
    started: bool,
    closed: bool,
    moved: bool,
    hdr: Option<HdrMode>,
    clipboard: Option<String>,
    displays: Option<Vec<HostDisplay>>,
    cursor: Option<HostCursor>,
    end: Option<Event>,
    rumble: [Option<(u16, u16)>; SLOTS],
    trigger_rumble: [Option<(u16, u16)>; SLOTS],
    led: [Option<[u8; 3]>; SLOTS],
    /// Left and right.
    trigger_effects: [[Option<TriggerEffect>; 2]; SLOTS],
    motion: BTreeMap<(u8, u8), u16>,
    bitrate: Option<u32>,
    latency: VecDeque<LatencySample>,
    video: VecDeque<(Instant, Vec<u8>)>,
    audio: VecDeque<(Instant, Vec<u8>)>,
}

impl State {
    fn is_empty(&self) -> bool {
        !self.moved
            && self.hdr.is_none()
            && self.clipboard.is_none()
            && self.displays.is_none()
            && self.cursor.is_none()
            && self.end.is_none()
            && self.rumble.iter().all(Option::is_none)
            && self.trigger_rumble.iter().all(Option::is_none)
            && self.led.iter().all(Option::is_none)
            && self.trigger_effects.iter().flatten().all(Option::is_none)
            && self.motion.is_empty()
            && self.bitrate.is_none()
            && self.latency.is_empty()
            && self.video.is_empty()
            && self.audio.is_empty()
    }

    /// The next event and, for video, when it was queued.
    fn take(&mut self) -> Option<(Option<Instant>, Event)> {
        let event = if std::mem::take(&mut self.moved) {
            Event::SessionMoved
        } else if let Some(mode) = self.hdr.take() {
            Event::HdrMode(mode)
        } else if let Some(text) = self.clipboard.take() {
            Event::Clipboard(text)
        } else if let Some(list) = self.displays.take() {
            Event::Displays(list)
        } else if let Some(cursor) = self.cursor.take() {
            Event::HostCursor(cursor)
        } else if let Some(end) = self.end.take() {
            end
        } else if let Some((slot, (low, high))) = take_slot(&mut self.rumble) {
            Event::GamepadRumble { slot, low, high }
        } else if let Some((slot, (left, right))) = take_slot(&mut self.trigger_rumble) {
            Event::GamepadTriggerRumble { slot, left, right }
        } else if let Some((slot, rgb)) = take_slot(&mut self.led) {
            Event::GamepadLed { slot, rgb }
        } else if let Some(slot) = self
            .trigger_effects
            .iter()
            .position(|sides| sides.iter().any(Option::is_some))
        {
            let [left, right] = std::mem::take(&mut self.trigger_effects[slot]);
            Event::GamepadTriggerEffects {
                slot: slot as u8,
                left,
                right,
            }
        } else if let Some(((slot, sensor), rate_hz)) = self.motion.pop_first() {
            Event::GamepadMotionRequest {
                slot,
                sensor,
                rate_hz,
            }
        } else if let Some(kbps) = self.bitrate.take() {
            Event::HostBitrate(kbps)
        } else if let Some(sample) = self.latency.pop_front() {
            Event::Latency(sample)
        } else {
            // Video and audio in the order they arrived.
            let video_first = match (self.video.front(), self.audio.front()) {
                (Some((video, _)), Some((audio, _))) => video <= audio,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => return None,
            };
            return Some(if video_first {
                let (queued, frame) = self.video.pop_front()?;
                (Some(queued), Event::Video(frame))
            } else {
                let (_, packet) = self.audio.pop_front()?;
                (None, Event::Audio(packet))
            });
        };
        Some((None, event))
    }
}

fn take_slot<T>(slots: &mut [Option<T>; SLOTS]) -> Option<(u8, T)> {
    slots.iter_mut().enumerate().find_map(|(slot, value)| {
        let value = value.take()?;
        Some((u8::try_from(slot).ok()?, value))
    })
}

pub(crate) struct Mailbox {
    state: Mutex<State>,
    ready: Condvar,
    waker: OnceLock<EventWake>,
    video_sink: Mutex<Option<VideoSink>>,
    audio_sink: Mutex<Option<AudioSink>>,
}

/// Held by a worker thread for as long as it may deliver events. When the last one is dropped
/// the consumer sees [`RecvTimeoutError::Disconnected`] once the queues are empty.
pub(crate) struct Producer(Arc<Mailbox>);

impl Drop for Producer {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.producers -= 1;
        drop(state);
        self.0.notify();
    }
}

impl std::ops::Deref for Producer {
    type Target = Mailbox;
    fn deref(&self) -> &Mailbox {
        &self.0
    }
}

impl Mailbox {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::default(),
            ready: Condvar::new(),
            waker: OnceLock::new(),
            video_sink: Mutex::new(None),
            audio_sink: Mutex::new(None),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn notify(&self) {
        self.ready.notify_all();
        if let Some(wake) = self.waker.get() {
            wake();
        }
    }

    pub(crate) fn producer(self: &Arc<Self>) -> Producer {
        let mut state = self.lock();
        state.producers += 1;
        state.started = true;
        drop(state);
        Producer(self.clone())
    }

    /// Queues a video frame, or hands it to the video sink: `Ok(true)` when the sink took it.
    pub(crate) fn video(&self, queued: Instant, frame: Vec<u8>) -> Result<bool, Refused> {
        let mut state = self.lock();
        if state.closed {
            return Err(Refused::Closed);
        }
        let sink = self
            .video_sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(sink) = sink.as_ref() {
            drop(state);
            return if sink(frame) {
                Ok(true)
            } else {
                Err(Refused::Full)
            };
        }
        drop(sink);
        if state.video.len() >= VIDEO_QUEUE {
            return Err(Refused::Full);
        }
        state.video.push_back((queued, frame));
        drop(state);
        self.notify();
        Ok(false)
    }

    /// Video goes to `sink` from now on (none: back to the queue). Frames already queued stay
    /// for the consumer. A sink call in progress ends before this returns.
    pub(crate) fn set_video_sink(&self, sink: Option<VideoSink>) {
        *self
            .video_sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = sink;
    }

    pub(crate) fn set_audio_sink(&self, sink: Option<AudioSink>) {
        *self
            .audio_sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = sink;
    }

    /// Queues an Opus packet (or hands it to the audio sink); `Ok(true)` when the oldest one
    /// was dropped to make room.
    pub(crate) fn audio(&self, queued: Instant, packet: Vec<u8>) -> Result<bool, Refused> {
        let mut state = self.lock();
        if state.closed {
            return Err(Refused::Closed);
        }
        let sink = self
            .audio_sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(sink) = sink.as_ref() {
            drop(state);
            sink(packet);
            return Ok(false);
        }
        drop(sink);
        let dropped = state.audio.len() >= AUDIO_QUEUE;
        if dropped {
            state.audio.pop_front();
        }
        state.audio.push_back((queued, packet));
        drop(state);
        self.notify();
        Ok(dropped)
    }

    /// Host feedback and Rustyshine extension events; each replaces an older value of its kind.
    pub(crate) fn control(&self, event: Event) {
        let mut state = self.lock();
        let slot = |slot: u8| usize::from(slot).min(SLOTS - 1);
        match event {
            Event::SessionMoved => state.moved = true,
            Event::HdrMode(mode) => state.hdr = Some(mode),
            Event::Clipboard(text) => state.clipboard = Some(text),
            Event::Displays(list) => state.displays = Some(list),
            Event::HostCursor(cursor) => state.cursor = Some(cursor),
            Event::GamepadRumble { slot: s, low, high } => {
                state.rumble[slot(s)] = Some((low, high))
            }
            Event::GamepadTriggerRumble {
                slot: s,
                left,
                right,
            } => state.trigger_rumble[slot(s)] = Some((left, right)),
            Event::GamepadLed { slot: s, rgb } => state.led[slot(s)] = Some(rgb),
            Event::GamepadTriggerEffects {
                slot: s,
                left,
                right,
            } => {
                let sides = &mut state.trigger_effects[slot(s)];
                for (waiting, new) in sides.iter_mut().zip([left, right]) {
                    *waiting = new.or(*waiting);
                }
            }
            Event::GamepadMotionRequest {
                slot,
                sensor,
                rate_hz,
            } => {
                state.motion.insert((slot, sensor), rate_hz);
            }
            Event::HostBitrate(kbps) => state.bitrate = Some(kbps),
            Event::Latency(sample) => {
                if state.latency.len() >= LATENCY_QUEUE {
                    state.latency.pop_front();
                }
                state.latency.push_back(sample);
            }
            Event::Video(frame) => state.video.push_back((Instant::now(), frame)),
            Event::Audio(packet) => state.audio.push_back((Instant::now(), packet)),
            end @ (Event::Error(_) | Event::HostEnded(_)) => {
                state.end.get_or_insert(end);
            }
        }
        drop(state);
        self.notify();
    }

    /// The stream ended; only the first reason is kept.
    pub(crate) fn end(&self, event: Event) {
        self.lock().end.get_or_insert(event);
        self.notify();
    }

    /// The consumer is gone: producers stop queueing.
    pub(crate) fn close(&self) {
        self.lock().closed = true;
        self.ready.notify_all();
    }

    /// Installs the consumer's wakeup, called after anything is queued (and once now if events
    /// are already waiting).
    pub(crate) fn set_waker(&self, wake: EventWake) -> Result<(), EventWake> {
        self.waker.set(wake)?;
        if !self.lock().is_empty() {
            self.notify();
        }
        Ok(())
    }

    /// The next event, waiting up to `timeout`, with the time a video frame was queued.
    pub(crate) fn recv(
        &self,
        timeout: Duration,
    ) -> Result<(Option<Instant>, Event), RecvTimeoutError> {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock();
        loop {
            if let Some(event) = state.take() {
                return Ok(event);
            }
            if state.started && state.producers == 0 {
                return Err(RecvTimeoutError::Disconnected);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(RecvTimeoutError::Timeout);
            }
            state = self
                .ready
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn next(mailbox: &Mailbox) -> Event {
        mailbox.recv(Duration::ZERO).expect("an event is waiting").1
    }

    #[test]
    fn a_video_sink_takes_frames_on_arrival_and_its_refusal_counts_as_full() {
        let mailbox = Mailbox::new();
        let taken = Arc::new(Mutex::new(Vec::new()));
        let room = Arc::new(AtomicUsize::new(2));
        {
            let (taken, room) = (taken.clone(), room.clone());
            mailbox.set_video_sink(Some(Box::new(move |frame| {
                if room.load(Ordering::SeqCst) == 0 {
                    return false;
                }
                room.fetch_sub(1, Ordering::SeqCst);
                taken.lock().unwrap().push(frame);
                true
            })));
        }
        assert_eq!(mailbox.video(Instant::now(), vec![1]), Ok(true));
        assert_eq!(mailbox.video(Instant::now(), vec![2]), Ok(true));
        assert_eq!(mailbox.video(Instant::now(), vec![3]), Err(Refused::Full));
        assert!(
            mailbox.recv(Duration::ZERO).is_err(),
            "nothing went to the queue"
        );
        mailbox.set_video_sink(None);
        assert_eq!(mailbox.video(Instant::now(), vec![4]), Ok(false));
        assert!(matches!(next(&mailbox), Event::Video(frame) if frame == [4]));
        assert_eq!(*taken.lock().unwrap(), [vec![1], vec![2]]);
    }

    #[test]
    fn the_wake_hook_runs_for_queued_work_only() {
        let mailbox = Mailbox::new();
        let _producer = mailbox.producer();
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = wakes.clone();
        mailbox
            .set_waker(Box::new(move || {
                counter.fetch_add(1, Ordering::Relaxed);
            }))
            .ok()
            .unwrap();
        assert_eq!(wakes.load(Ordering::Relaxed), 0, "nothing was waiting");
        for _ in 0..VIDEO_QUEUE {
            mailbox.video(Instant::now(), vec![]).unwrap();
        }
        assert_eq!(mailbox.video(Instant::now(), vec![]), Err(Refused::Full));
        assert_eq!(wakes.load(Ordering::Relaxed), VIDEO_QUEUE);
        mailbox.audio(Instant::now(), vec![]).unwrap();
        assert_eq!(wakes.load(Ordering::Relaxed), VIDEO_QUEUE + 1);
    }

    #[test]
    fn a_moved_session_and_the_end_overtake_full_media_queues() {
        let mailbox = Mailbox::new();
        let _producer = mailbox.producer();
        for frame in 0..VIDEO_QUEUE as u8 {
            mailbox.video(Instant::now(), vec![frame]).unwrap();
        }
        mailbox.control(Event::SessionMoved);
        mailbox.control(Event::Clipboard("new".into()));
        mailbox.control(Event::Displays(Vec::new()));
        mailbox.end(Event::Error("disconnected".into()));
        assert!(matches!(next(&mailbox), Event::SessionMoved));
        assert!(matches!(next(&mailbox), Event::Clipboard(text) if text == "new"));
        assert!(matches!(next(&mailbox), Event::Displays(list) if list.is_empty()));
        assert!(matches!(next(&mailbox), Event::Error(_)));
        assert!(matches!(next(&mailbox), Event::Video(frame) if frame == [0]));
    }

    #[test]
    fn controller_feedback_keeps_the_latest_value_per_slot() {
        let mailbox = Mailbox::new();
        let _producer = mailbox.producer();
        for frame in 0..VIDEO_QUEUE as u8 {
            mailbox.video(Instant::now(), vec![frame]).unwrap();
        }
        // The stop arrives while the media queue is full and replaces the running rumble.
        mailbox.control(Event::GamepadRumble {
            slot: 1,
            low: 9000,
            high: 9000,
        });
        mailbox.control(Event::GamepadRumble {
            slot: 1,
            low: 0,
            high: 0,
        });
        mailbox.control(Event::GamepadLed {
            slot: 0,
            rgb: [1, 2, 3],
        });
        mailbox.control(Event::GamepadLed {
            slot: 0,
            rgb: [4, 5, 6],
        });
        for (left, right) in [
            (Some([1; 11]), None),
            (None, Some([2; 11])),
            (Some([3; 11]), None),
        ] {
            mailbox.control(Event::GamepadTriggerEffects {
                slot: 2,
                left,
                right,
            });
        }
        mailbox.control(Event::GamepadMotionRequest {
            slot: 0,
            sensor: 1,
            rate_hz: 100,
        });
        mailbox.control(Event::GamepadMotionRequest {
            slot: 0,
            sensor: 1,
            rate_hz: 0,
        });
        assert!(matches!(
            next(&mailbox),
            Event::GamepadRumble {
                slot: 1,
                low: 0,
                high: 0
            }
        ));
        assert!(matches!(
            next(&mailbox),
            Event::GamepadLed {
                slot: 0,
                rgb: [4, 5, 6]
            }
        ));
        assert!(
            matches!(
                next(&mailbox),
                Event::GamepadTriggerEffects {
                    slot: 2,
                    left: Some([3, ..]),
                    right: Some([2, ..])
                }
            ),
            "the newest of each trigger, both in one event"
        );
        assert!(matches!(
            next(&mailbox),
            Event::GamepadMotionRequest {
                slot: 0,
                sensor: 1,
                rate_hz: 0
            }
        ));
        assert!(matches!(next(&mailbox), Event::Video(_)));
    }

    #[test]
    fn audio_drops_its_oldest_packet_and_media_keeps_arrival_order() {
        let mailbox = Mailbox::new();
        let _producer = mailbox.producer();
        let start = Instant::now();
        for packet in 0..AUDIO_QUEUE as u8 {
            assert_eq!(mailbox.audio(start, vec![packet]), Ok(false));
        }
        assert_eq!(mailbox.audio(start, vec![99]), Ok(true));
        mailbox
            .video(start - Duration::from_millis(1), vec![7])
            .unwrap();
        assert!(matches!(next(&mailbox), Event::Video(frame) if frame == [7]));
        assert!(matches!(next(&mailbox), Event::Audio(packet) if packet == [1]));
    }

    #[test]
    fn hdr_received_while_video_waits_comes_first_and_keeps_the_frame() {
        let mailbox = Mailbox::new();
        let _producer = mailbox.producer();
        mailbox.video(Instant::now(), vec![1, 2, 3]).unwrap();
        let mode = HdrMode {
            enabled: true,
            metadata: None,
        };
        mailbox.control(Event::HdrMode(mode));
        assert!(matches!(next(&mailbox), Event::HdrMode(received) if received == mode));
        assert!(matches!(next(&mailbox), Event::Video(frame) if frame == [1, 2, 3]));
    }

    #[test]
    fn the_consumer_sees_the_end_then_disconnection_after_the_last_producer() {
        let mailbox = Mailbox::new();
        let producer = mailbox.producer();
        assert_eq!(
            mailbox.recv(Duration::ZERO).unwrap_err(),
            RecvTimeoutError::Timeout
        );
        mailbox.audio(Instant::now(), vec![1]).unwrap();
        drop(producer);
        assert!(matches!(next(&mailbox), Event::Audio(_)));
        assert_eq!(
            mailbox.recv(Duration::from_millis(10)).unwrap_err(),
            RecvTimeoutError::Disconnected
        );
        mailbox.close();
        assert_eq!(mailbox.video(Instant::now(), vec![]), Err(Refused::Closed));
    }

    #[test]
    fn a_waiting_consumer_wakes_up_for_a_frame() {
        let mailbox = Mailbox::new();
        let producer = mailbox.producer();
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            producer.video(Instant::now(), vec![5]).unwrap();
        });
        let (queued, event) = mailbox.recv(Duration::from_secs(5)).unwrap();
        assert!(queued.is_some());
        assert!(matches!(event, Event::Video(frame) if frame == [5]));
        sender.join().unwrap();
    }
}
