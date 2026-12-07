//! The receiving thread of a media channel: the socket, the keep-alive ping, the receiver
//! that turns packets into frames, and where the frames go.
use super::{AudioReceiver, VideoCounters, VideoReceiver};
#[cfg(feature = "fault-injection")]
use crate::fault;
use crate::{
    VideoCodec,
    transport::{Datagrams, udp_peer_not_ready, udp_retry},
};
use crate::{
    control,
    mailbox::{Mailbox, Refused},
    metrics::Counters,
};
use anyhow::Result;
use std::{
    net::UdpSocket,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// While the video thread drops frames, keyframes are requested at most this often.
const KEYFRAME_REQUEST_INTERVAL: Duration = Duration::from_millis(250);

pub(crate) enum ReceiverKind {
    Video(Box<VideoReceiver>),
    Audio(AudioReceiver),
}

impl ReceiverKind {
    fn process(&mut self, packet: Option<&mut [u8]>, out: &mut Vec<Vec<u8>>) -> bool {
        match self {
            Self::Video(rx) => match packet {
                Some(data) => rx.push(data, out),
                None => rx.poll(out),
            },
            Self::Audio(rx) => {
                match packet {
                    Some(data) => rx.push(data, out),
                    None => rx.poll(out),
                };
                false
            }
        }
    }
}

pub(crate) struct MediaChannel {
    pub(crate) socket: UdpSocket,
    pub(crate) binding: [u8; 16],
    pub(crate) receiver: ReceiverKind,
    pub(crate) codec: VideoCodec,
    pub(crate) metrics: Arc<Counters>,
    pub(crate) control_wake: Arc<control::ControlWake>,
    /// Lost frames the control thread asks the host to invalidate.
    pub(crate) invalidate: Arc<Mutex<Option<(u32, u32)>>>,
}

impl MediaChannel {
    pub(crate) fn run(
        mut self,
        events: &Mailbox,
        idr: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
    ) -> Result<()> {
        let video = matches!(self.receiver, ReceiverKind::Video(_));
        let mut ping = [0; 20];
        ping[..16].copy_from_slice(&self.binding);
        let mut sequence = 0u32;
        let mut last_ping = Instant::now() - Duration::from_secs(1);
        let mut last_video = Instant::now();
        let opened = last_video;
        let mut saw_media = false;
        let mut datagrams = Datagrams::new();
        let mut frames = vec![];
        let mut needs_key = false;
        // Keyframe requests while frames are dropped for a slow consumer: one per interval,
        // not one per dropped frame, so a backlog does not turn into a burst of keyframes.
        let mut last_request: Option<Instant> = None;
        let control_wake = self.control_wake.clone();
        let mut request_key = |idr: &AtomicBool| {
            let now = Instant::now();
            if last_request.is_none_or(|at| now.duration_since(at) >= KEYFRAME_REQUEST_INTERVAL) {
                last_request = Some(now);
                idr.store(true, Ordering::Relaxed);
                control_wake.signal();
            }
        };
        let mut video_counters = VideoCounters::default();
        if video && let Ok(size) = socket2::SockRef::from(&self.socket).recv_buffer_size() {
            self.metrics
                .video_receive_buffer
                .store(size as u64, Ordering::Relaxed);
        }
        let mut last_cpu = Instant::now();
        #[cfg(feature = "fault-injection")]
        let mut loss = fault::Loss::new(video);
        while !stop.load(Ordering::Acquire) {
            let starting = !saw_media && opened.elapsed() < Duration::from_secs(5);
            if last_ping.elapsed() >= Duration::from_millis(500) {
                sequence = sequence.wrapping_add(1);
                ping[16..].copy_from_slice(&sequence.to_be_bytes());
                if let Err(error) = self.socket.send(&ping)
                    && !udp_retry(&error)
                    && !(starting && udp_peer_not_ready(&error))
                {
                    return Err(error.into());
                }
                last_ping = Instant::now();
            }
            let packet = match datagrams.recv(&self.socket) {
                Ok(packet) => packet,
                Err(e) if udp_retry(&e) => None,
                Err(e) if starting && udp_peer_not_ready(&e) => None,
                Err(e) => return Err(e.into()),
            };
            #[cfg(feature = "fault-injection")]
            let packet = packet.filter(|_| !loss.drop());
            if self.receiver.process(packet, &mut frames) {
                idr.store(true, Ordering::Relaxed);
                self.control_wake.signal();
            }
            if let ReceiverKind::Video(receiver) = &mut self.receiver
                && let Some(range) = receiver.take_invalidation()
            {
                *self.invalidate.lock().expect("invalidation slot poisoned") = Some(range);
                self.control_wake.signal();
            }
            saw_media |= !frames.is_empty();
            if let ReceiverKind::Video(receiver) = &self.receiver {
                let counters = receiver.counters();
                if counters != video_counters {
                    let m = &self.metrics;
                    m.video_network_drops
                        .store(counters.transport_drops, Ordering::Relaxed);
                    m.host_processing_total_us
                        .store(counters.host_processing_us, Ordering::Relaxed);
                    m.host_processing_samples
                        .store(counters.host_processing_samples, Ordering::Relaxed);
                    m.video_packets_expected
                        .store(counters.packets_expected, Ordering::Relaxed);
                    m.video_packets_received
                        .store(counters.packets_received, Ordering::Relaxed);
                    m.video_fec_repaired
                        .store(counters.fec_repaired, Ordering::Relaxed);
                    m.video_assembled
                        .store(counters.assembled, Ordering::Relaxed);
                    m.video_assembly_total_us
                        .store(counters.assembly_time.as_micros() as u64, Ordering::Relaxed);
                    m.video_fec_total_us
                        .store(counters.fec_time.as_micros() as u64, Ordering::Relaxed);
                    video_counters = counters;
                }
                if last_cpu.elapsed() >= Duration::from_millis(500)
                    && let Some(cpu) = crate::scheduling::thread_cpu_time()
                {
                    last_cpu = Instant::now();
                    self.metrics
                        .video_receive_cpu_us
                        .store(cpu.as_micros() as u64, Ordering::Relaxed);
                }
            }
            for frame in frames.drain(..) {
                if video {
                    last_video = Instant::now();
                    self.metrics.video_complete.fetch_add(1, Ordering::Relaxed);
                    if needs_key && !self.codec.is_random_access(&frame) {
                        self.metrics
                            .video_queue_drops
                            .fetch_add(1, Ordering::Relaxed);
                        request_key(&idr);
                        continue;
                    }
                    match events.video(last_video, frame) {
                        Ok(sunk) => {
                            needs_key = false;
                            if sunk {
                                // The decoder took it as it arrived: no time in the queue.
                                self.metrics.dequeue(Duration::ZERO);
                            }
                        }
                        Err(Refused::Full) => {
                            self.metrics
                                .video_queue_drops
                                .fetch_add(1, Ordering::Relaxed);
                            needs_key = true;
                            request_key(&idr);
                        }
                        Err(Refused::Closed) => return Ok(()),
                    }
                } else {
                    match events.audio(Instant::now(), frame) {
                        Ok(false) => {}
                        Ok(true) => {
                            self.metrics
                                .audio_queue_drops
                                .fetch_add(1, Ordering::Relaxed);
                        }
                        Err(_) => return Ok(()),
                    }
                }
            }
            if video && last_video.elapsed() >= Duration::from_secs(15) {
                let failures = match &self.receiver {
                    ReceiverKind::Video(receiver) => receiver.counters().decrypt_failures,
                    ReceiverKind::Audio(_) => 0,
                };
                anyhow::ensure!(
                    failures == 0,
                    "video packets did not authenticate ({failures}): the stream key or encryption mode does not match the host"
                );
                anyhow::bail!("video stream timed out");
            }
        }
        Ok(())
    }
}
