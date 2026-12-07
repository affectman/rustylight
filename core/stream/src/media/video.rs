//! The video receiver: RTP packets become complete, FEC-repaired, decrypted access units.
use crate::extensions::FrameLog;
use crate::fec::{self, Code};
use ring::aead::{self, Aad, LessSafeKey, Nonce, Tag, UnboundKey};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const VIDEO_WINDOW: u32 = 4;

/// How long an incomplete video frame waits once packets of a later frame arrive. The host
/// sends a frame's packets before the next frame's, so the gap is a loss unless the network
/// reordered packets; this covers that, while recovery starts within a frame at 120 fps instead
/// of four frames later.
pub(super) const VIDEO_REORDER_TIME: Duration = Duration::from_millis(4);

pub(super) const IDR_RETRY: Duration = Duration::from_millis(250);

/// How long a reference invalidation may take before a keyframe is requested instead.
pub(super) const RFI_TIMEOUT: Duration = Duration::from_millis(250);

/// Packet buffers kept for the next frames: enough for a 2 MB keyframe (about 1700 packets of
/// 1200 bytes), about 3 MB held. With 256, every frame above 300 KB allocated and freed most of
/// its packets: `receive_throughput` put an 800 KB frame at 203 µs, now 65 µs (p50).
const VIDEO_SHARD_POOL: usize = 2048;

#[derive(Clone, Copy)]
struct VideoHeader {
    frame: u32,
    block: usize,
    blocks: usize,
    index: usize,
    data: usize,
    repair: usize,
}

impl VideoHeader {
    fn parse(packet: &[u8]) -> Option<Self> {
        if !(144..=1516).contains(&packet.len()) || packet[0] != 0x90 {
            return None;
        }
        let info = u32::from_le_bytes(packet[28..32].try_into().ok()?);
        let data = (info >> 22) as usize;
        let percent = ((info >> 4) & 255) as usize;
        let index = ((info >> 12) & 1023) as usize;
        let repair = (data * percent).div_ceil(100);
        let blocks = (packet[27] >> 6) as usize + 1;
        let block = ((packet[27] >> 4) & 3) as usize;
        if data == 0
            || index >= data + repair
            || (repair > 0 && data + repair > 255)
            || block >= blocks
        {
            return None;
        }
        Some(Self {
            frame: u32::from_le_bytes(packet[20..24].try_into().ok()?),
            block,
            blocks,
            index,
            data,
            repair,
        })
    }
}

pub(super) struct Block {
    pub(super) data: usize,
    pub(super) parity: usize,
    pub(super) received: usize,
    pub(super) complete: bool,
    /// Completed with parity standing in for a lost data packet.
    pub(super) repaired: bool,
    /// Time spent rebuilding lost data packets from parity.
    pub(super) fec_time: Duration,
    pub(super) shards: Vec<Option<Vec<u8>>>,
}

impl Block {
    pub(super) fn new(data: usize, parity: usize) -> Self {
        Self {
            data,
            parity,
            received: 0,
            complete: false,
            repaired: false,
            fec_time: Duration::ZERO,
            shards: vec![None; data + parity],
        }
    }

    pub(super) fn insert(
        &mut self,
        index: usize,
        payload: &[u8],
        code: Code,
        pool: Option<&mut Vec<Vec<u8>>>,
    ) -> bool {
        if self.complete || self.shards[index].is_some() {
            return false;
        }
        let mut bytes = pool.and_then(Vec::pop).unwrap_or_default();
        bytes.clear();
        bytes.reserve_exact(payload.len());
        bytes.extend_from_slice(payload);
        self.shards[index] = Some(bytes);
        self.received += 1;
        if self.received >= self.data {
            let missing = self.shards[..self.data].iter().any(Option::is_none);
            let started = missing.then(Instant::now);
            let recovered = fec::recover(code, &mut self.shards, self.data);
            if let Some(started) = started {
                self.fec_time += started.elapsed();
            }
            if recovered {
                self.complete = true;
                self.repaired = missing;
                self.shards.truncate(self.data);
            }
        }
        true
    }
}

pub(super) struct Frame {
    blocks: Vec<Option<Block>>,
    width: usize,
    first_seen: Instant,
    last_progress: Instant,
}

impl Frame {
    fn insert(&mut self, h: VideoHeader, payload: &[u8], now: Instant, pool: &mut Vec<Vec<u8>>) {
        if self.width != payload.len() || self.blocks.len() != h.blocks {
            return;
        }
        let part = self.blocks[h.block].get_or_insert_with(|| Block::new(h.data, h.repair));
        if part.data == h.data
            && part.parity == h.repair
            && part.insert(h.index, payload, Code::Video, Some(pool))
        {
            self.last_progress = now;
        }
    }

    fn ready(&self) -> bool {
        self.blocks
            .iter()
            .all(|b| b.as_ref().is_some_and(|b| b.complete))
    }

    fn repaired_blocks(&self) -> u64 {
        self.blocks.iter().flatten().filter(|b| b.repaired).count() as u64
    }

    fn fec_time(&self) -> Duration {
        self.blocks.iter().flatten().map(|b| b.fec_time).sum()
    }

    /// The frame's type (1 predicted, 2 IDR, 4 intra refresh, 5 first frame after a reference
    /// invalidation), host processing time and access unit.
    fn into_unit(self, pool: &mut Vec<Vec<u8>>) -> Option<(u8, u16, Vec<u8>)> {
        let first = self.blocks.first()?.as_ref()?.shards.first()?.as_ref()?;
        if first[0] != 1 || !matches!(first[3], 1 | 2 | 4 | 5) {
            return None;
        }
        let kind = first[3];
        let processing_tenths_ms = u16::from_le_bytes([first[1], first[2]]);
        // Older hosts leave the last payload length at 0: the last packet is then full.
        let tail = match u16::from_le_bytes([first[4], first[5]]) as usize {
            0 => self.width,
            tail => tail,
        };
        if tail > self.width {
            return None;
        }
        let count: usize = self.blocks.iter().flatten().map(|b| b.data).sum();
        let total = ((count - 1) * self.width + tail).checked_sub(8)?;
        if total == 0 {
            return None;
        }
        let mut unit = Vec::with_capacity(total);
        for (i, bytes) in self
            .blocks
            .into_iter()
            .flatten()
            .flat_map(|b| b.shards)
            .enumerate()
        {
            let bytes = bytes?;
            let start = if i == 0 { 8 } else { 0 };
            let end = if i + 1 == count { tail } else { self.width };
            unit.extend_from_slice(bytes.get(start..end)?);
            if pool.len() < VIDEO_SHARD_POOL {
                pool.push(bytes);
            }
        }
        Some((kind, processing_tenths_ms, unit))
    }
}

/// Cumulative receive statistics of one video stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct VideoCounters {
    pub transport_drops: u64,
    pub host_processing_us: u64,
    pub host_processing_samples: u64,
    /// Packets the sequence numbers say were sent, and unique packets received.
    pub packets_expected: u64,
    pub packets_received: u64,
    pub fec_repaired: u64,
    /// Encrypted packets that failed authentication: a key or encryption mode mismatch.
    pub decrypt_failures: u64,
    /// Frames handed on, and the sum of their first packet to the frame being complete.
    pub assembled: u64,
    pub assembly_time: Duration,
    /// Time spent rebuilding lost packets from parity.
    pub fec_time: Duration,
}

/// Frames lost since the last good one while the host recovers them by reference invalidation.
struct Recovering {
    first: u32,
    last: u32,
    since: Instant,
}

pub(crate) struct VideoReceiver {
    cipher: Option<LessSafeKey>,
    pub(super) frames: HashMap<u32, Frame>,
    pub(super) pool: Vec<Vec<u8>>,
    next: u32,
    need_key: bool,
    retry_after: Option<Instant>,
    /// The host can repair a loss by invalidating references instead of sending a keyframe.
    rfi: bool,
    recovering: Option<Recovering>,
    /// The lost range to report to the host, taken by the stream.
    invalidate: Option<(u32, u32)>,
    counters: VideoCounters,
    last_sequence: Option<u16>,
    seen_sequences: u128,
    frame_log: Option<Arc<Mutex<FrameLog>>>,
}

impl VideoReceiver {
    pub(crate) fn new(key: Option<[u8; 16]>) -> Self {
        let cipher =
            key.map(|k| LessSafeKey::new(UnboundKey::new(&aead::AES_128_GCM, &k).unwrap()));
        Self {
            cipher,
            frames: HashMap::new(),
            pool: Vec::new(),
            next: 1,
            need_key: true,
            retry_after: None,
            rfi: false,
            recovering: None,
            invalidate: None,
            counters: VideoCounters::default(),
            last_sequence: None,
            // Sequence numbers before the first packet are outside our sample.
            seen_sequences: u128::MAX,
            frame_log: None,
        }
    }

    /// Recover lost frames by reference invalidation when the host and the decoder support it.
    pub(crate) fn with_rfi(mut self, enabled: bool) -> Self {
        self.rfi = enabled;
        self
    }

    /// The lost frames the host should invalidate, once per change of the range.
    pub(crate) fn take_invalidation(&mut self) -> Option<(u32, u32)> {
        self.invalidate.take()
    }

    /// A frame is gone. With RFI the range grows and is reported; otherwise (and before the
    /// first keyframe, when there is nothing to refer to) only a keyframe helps.
    fn lose(&mut self, frame: u32, now: Instant) {
        if !self.rfi || self.need_key {
            self.need_key = true;
            return;
        }
        let range = self.recovering.get_or_insert(Recovering {
            first: frame,
            last: frame,
            since: now,
        });
        if frame.wrapping_sub(range.last) < 0x8000 {
            range.last = frame;
        }
        self.invalidate = Some((range.first, range.last));
    }

    /// Record completion times by frame number, for latency probes.
    pub(crate) fn with_frame_log(mut self, log: Arc<Mutex<FrameLog>>) -> Self {
        self.frame_log = Some(log);
        self
    }

    pub(super) fn count_packet(&mut self, sequence: u16) {
        let step = self
            .last_sequence
            .map_or(1, |last| sequence.wrapping_sub(last));
        if (1..0x8000).contains(&step) {
            self.counters.packets_expected += u64::from(step);
            self.last_sequence = Some(sequence);
            self.seen_sequences = self
                .seen_sequences
                .checked_shl(u32::from(step))
                .unwrap_or(0)
                | 1;
        } else {
            let behind = u32::from(step.wrapping_neg());
            let Some(bit) = 1u128.checked_shl(behind) else {
                return;
            };
            if self.seen_sequences & bit != 0 {
                return;
            }
            self.seen_sequences |= bit;
        }
        self.counters.packets_received += 1;
    }

    fn open<'a>(&self, packet: &'a mut [u8]) -> Option<&'a [u8]> {
        let Some(cipher) = &self.cipher else {
            return Some(packet);
        };
        if !(176..=1548).contains(&packet.len()) || packet[8..12] != [0, 0, 0, b'V'] {
            return None;
        }
        let (envelope, body) = packet.split_at_mut(32);
        let nonce = Nonce::assume_unique_for_key(envelope[..12].try_into().ok()?);
        let tag = Tag::from(<[u8; 16]>::try_from(&envelope[16..]).ok()?);
        cipher
            .open_in_place_separate_tag(nonce, Aad::empty(), tag, body, 0..)
            .ok()?;
        (envelope[12..16] == body[20..24]).then_some(body)
    }

    pub(crate) fn push(&mut self, packet: &mut [u8], out: &mut Vec<Vec<u8>>) -> bool {
        let encrypted = self.cipher.is_some();
        let Some(packet) = self.open(packet) else {
            if encrypted {
                self.counters.decrypt_failures += 1;
            }
            return false;
        };
        let Some(h) = VideoHeader::parse(packet) else {
            return false;
        };
        let sequence = u16::from_be_bytes([packet[2], packet[3]]);
        self.count_packet(sequence);
        let ahead = h.frame.wrapping_sub(self.next);
        if ahead > i32::MAX as u32 {
            return false;
        }
        if ahead >= VIDEO_WINDOW {
            self.counters.transport_drops += u64::from(ahead - (VIDEO_WINDOW - 1));
            self.next = h.frame.wrapping_sub(VIDEO_WINDOW - 1);
            self.frames
                .retain(|id, _| id.wrapping_sub(self.next) < VIDEO_WINDOW);
            self.need_key = true;
        }
        let now = Instant::now();
        let payload = &packet[32..];
        self.frames
            .entry(h.frame)
            .or_insert_with(|| Frame {
                blocks: (0..h.blocks).map(|_| None).collect(),
                width: payload.len(),
                first_seen: now,
                last_progress: now,
            })
            .insert(h, payload, now, &mut self.pool);
        self.drain(now, out)
    }

    pub(crate) fn poll(&mut self, out: &mut Vec<Vec<u8>>) -> bool {
        self.drain(Instant::now(), out)
    }

    pub(crate) fn counters(&self) -> VideoCounters {
        self.counters
    }

    pub(super) fn drain(&mut self, now: Instant, out: &mut Vec<Vec<u8>>) -> bool {
        let mut lost = false;
        while !self.frames.is_empty() {
            if self.frames.get(&self.next).is_some_and(Frame::ready) {
                let frame = self.frames.remove(&self.next).unwrap();
                self.counters.fec_repaired += frame.repaired_blocks();
                self.counters.fec_time += frame.fec_time();
                let first_seen = frame.first_seen;
                let unit = frame.into_unit(&mut self.pool);
                // While waiting, only a frame that does not depend on the lost ones may pass:
                // an IDR, or after a reference invalidation also the host's recovery frame.
                let usable = |kind: u8| {
                    if self.need_key {
                        kind == 2
                    } else if self.recovering.is_some() {
                        matches!(kind, 2 | 4 | 5)
                    } else {
                        true
                    }
                };
                match unit {
                    Some((kind, processing, bytes)) if usable(kind) => {
                        self.need_key = false;
                        self.recovering = None;
                        self.retry_after = None;
                        if processing > 0 {
                            self.counters.host_processing_us += u64::from(processing) * 100;
                            self.counters.host_processing_samples += 1;
                        }
                        if let Some(log) = &self.frame_log {
                            log.lock().expect("frame log poisoned").push(self.next, now);
                        }
                        self.counters.assembled += 1;
                        self.counters.assembly_time += now.saturating_duration_since(first_seen);
                        out.push(bytes);
                    }
                    _ => {
                        self.lose(self.next, now);
                        lost = true;
                    }
                }
            } else {
                let missed = self.frames.iter().any(|(&id, f)| {
                    if id == self.next {
                        now.saturating_duration_since(f.last_progress) >= Duration::from_millis(100)
                    } else {
                        now.saturating_duration_since(f.first_seen) >= VIDEO_REORDER_TIME
                    }
                });
                if !missed {
                    break;
                }
                self.frames.remove(&self.next);
                self.counters.transport_drops += 1;
                self.lose(self.next, now);
                lost = true;
            }
            self.next = self.next.wrapping_add(1);
        }
        // The host did not repair the loss in time: fall back to a keyframe.
        if self
            .recovering
            .as_ref()
            .is_some_and(|range| now.saturating_duration_since(range.since) >= RFI_TIMEOUT)
        {
            self.recovering = None;
            self.invalidate = None;
            self.need_key = true;
            lost = true;
        }
        if self.need_key
            && (lost || self.retry_after.is_some())
            && self.retry_after.is_none_or(|t| t <= now)
        {
            self.retry_after = Some(now + IDR_RETRY);
            true
        } else {
            false
        }
    }
}
