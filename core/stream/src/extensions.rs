//! Rustyshine control-channel extensions (see `rustyshine-protocol/src/extensions.rs`).
//!
//! The host offers them in serverinfo, the client enables a subset in ANNOUNCE
//! (`x-rs-general.extensions`). Kinds 0x5600–0x56FF; Sunshine owns 0x55xx.
use serde::Serialize;
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

pub const ADAPTIVE_BITRATE: u32 = 1 << 0;
pub const CLIPBOARD: u32 = 1 << 1;
pub const LATENCY_PROBE: u32 = 1 << 2;
pub const SESSION_TAKEOVER: u32 = 1 << 3;
pub const DISPLAY_SELECT: u32 = 1 << 4;
pub const MICROPHONE: u32 = 1 << 5;
pub const CLIPBOARD_BINARY: u32 = 1 << 6;
/// The client draws the host's pointer as its own cursor, with the shape the host sends.
/// Bit 7 is the host's restart offer and bit 9 its offer to keep session reports; neither
/// is a stream feature, so the client never announces them.
pub const CLIENT_CURSOR: u32 = 1 << 8;
pub const KNOWN: u32 = 0x17f;

pub(crate) const NETWORK_REPORT: u16 = 0x5601;
pub(crate) const BITRATE_CHANGED: u16 = 0x5602;
pub(crate) const CLIPBOARD_TEXT: u16 = 0x5610;
pub(crate) const PROBE: u16 = 0x5620;
pub(crate) const PROBE_ACK: u16 = 0x5621;
pub(crate) const SESSION_MOVED: u16 = 0x5630;
pub(crate) const DISPLAYS: u16 = 0x5640;
pub(crate) const SELECT_DISPLAY: u16 = 0x5641;
pub(crate) const MICROPHONE_AUDIO: u16 = 0x5650;
/// Host: one pointer shape in chunks: `id u32, width u16, height u16, hot_x u16, hot_y u16,
/// RGBA`.
pub(crate) const CURSOR_SHAPE: u16 = 0x5660;
/// Host: `flags u8, shape u32`. Bit 0 visible, bit 1 the client may draw it.
pub(crate) const CURSOR_STATE: u16 = 0x5661;
/// Client: `u8`, 1 while it draws the pointer itself.
pub(crate) const CURSOR_MODE: u16 = 0x5662;

/// Clipboard text above this size is neither sent nor accepted.
pub const CLIPBOARD_LIMIT: usize = 256 * 1024;
/// Windows draws pointers of at most 256×256.
const CURSOR_SIDE: u16 = 256;
pub(crate) const CURSOR_LIMIT: usize = 12 + 4 * CURSOR_SIDE as usize * CURSOR_SIDE as usize;
pub(crate) const CHUNK: usize = 1200;

/// The host's pointer as straight-alpha RGBA, `width × height` pixels at the host's scale.
#[derive(Clone, PartialEq, Eq)]
pub struct CursorImage {
    pub id: u32,
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for CursorImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "CursorImage({:08x}, {}×{}, hot {},{})",
            self.id, self.width, self.height, self.hot_x, self.hot_y
        )
    }
}

impl CursorImage {
    pub(crate) fn parse(p: &[u8]) -> Option<Self> {
        let (width, height) = (u16_at(p, 4)?, u16_at(p, 6)?);
        let (hot_x, hot_y) = (u16_at(p, 8)?, u16_at(p, 10)?);
        let size = 4 * usize::from(width) * usize::from(height);
        (width > 0
            && height > 0
            && width <= CURSOR_SIDE
            && height <= CURSOR_SIDE
            && hot_x < width
            && hot_y < height
            && p.len() == 12 + size)
            .then(|| Self {
                id: u32_at(p, 0).unwrap_or_default(),
                width,
                height,
                hot_x,
                hot_y,
                rgba: p[12..].to_vec(),
            })
    }
}

/// What the client should show for the host's pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostCursor {
    pub visible: bool,
    /// The client may draw the pointer. Without it the pointer is in the picture (the
    /// host's sign-in screen, for one) and a local cursor would be a second one.
    pub available: bool,
    /// The shape; none when the host named one this client does not have.
    pub image: Option<Arc<CursorImage>>,
}

/// Pointer shapes by id, most recently used last. The host remembers fewer than this, so
/// any shape it names without sending is still here.
#[derive(Default)]
pub(crate) struct CursorShapes(VecDeque<Arc<CursorImage>>);

impl CursorShapes {
    const KEPT: usize = 64;

    pub(crate) fn insert(&mut self, image: CursorImage) {
        self.0.retain(|known| known.id != image.id);
        if self.0.len() >= Self::KEPT {
            self.0.pop_front();
        }
        self.0.push_back(Arc::new(image));
    }

    fn get(&mut self, id: u32) -> Option<Arc<CursorImage>> {
        let index = self.0.iter().position(|known| known.id == id)?;
        let image = self.0.remove(index)?;
        self.0.push_back(image.clone());
        Some(image)
    }

    /// The pointer a `CURSOR_STATE` message describes.
    pub(crate) fn state(&mut self, p: &[u8]) -> Option<HostCursor> {
        let flags = *p.first()?;
        Some(HostCursor {
            visible: flags & 1 != 0,
            available: flags & 2 != 0,
            image: self.get(u32_at(p, 1)?),
        })
    }
}
/// Probes are sampled: at most one per this interval.
pub(crate) const PROBE_INTERVAL: Duration = Duration::from_millis(100);

/// A host monitor the client can switch capture to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HostDisplay {
    pub id: u32,
    pub name: String,
    pub width: u16,
    pub height: u16,
    pub hz: u16,
    pub hdr: bool,
    pub active: bool,
}

/// One input-to-frame measurement. All values in microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LatencySample {
    /// From sending the input until the first changed frame was reassembled here.
    pub input_to_frame_us: u32,
    /// Host: input received until the capture of the first changed frame.
    pub host_input_to_capture_us: u32,
    /// Host: that capture until its last UDP packet left.
    pub host_capture_to_send_us: u32,
}

pub(crate) type MicrophoneFrame = (u16, Vec<u8>);

/// Network health for the host's bitrate controller, and since Rustylight 1.7 what the
/// client's own pipeline did with the video over the same interval.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct NetworkReport {
    pub interval_ms: u16,
    pub expected: u32,
    pub lost: u32,
    pub fec_recovered: u16,
    pub dropped: u16,
    pub rtt_us: u32,
    pub jitter_us: u32,
    /// Complete frames the stream dropped before the decoder: a full queue, or waiting for
    /// a keyframe after one.
    pub queue_drops: u16,
    /// What the application's decoder reported, when it reports.
    pub decoder: Option<DecoderInterval>,
}

/// The decoder over one report interval.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DecoderInterval {
    pub decoded: u16,
    pub dropped: u16,
    /// The 95th percentile of the decode times, when the application measures them.
    pub decode_p95_us: Option<u32>,
}

/// Bits of the report's decoder flags.
const DECODER_COUNTS: u8 = 1;
const DECODER_TIMES: u8 = 2;

impl NetworkReport {
    /// The first 22 bytes are the report every Rustyshine host reads. Hosts that predate the
    /// pipeline fields ignore the 11 bytes after them.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(33);
        out.extend(self.interval_ms.to_le_bytes());
        out.extend(self.expected.to_le_bytes());
        out.extend(self.lost.to_le_bytes());
        out.extend(self.fec_recovered.to_le_bytes());
        out.extend(self.dropped.to_le_bytes());
        out.extend(self.rtt_us.to_le_bytes());
        out.extend(self.jitter_us.to_le_bytes());
        out.extend(self.queue_drops.to_le_bytes());
        let decoder = self.decoder.unwrap_or_default();
        let flags = match self.decoder {
            None => 0,
            Some(d) => {
                DECODER_COUNTS
                    | if d.decode_p95_us.is_some() {
                        DECODER_TIMES
                    } else {
                        0
                    }
            }
        };
        out.push(flags);
        out.extend(decoder.decoded.to_le_bytes());
        out.extend(decoder.dropped.to_le_bytes());
        out.extend(decoder.decode_p95_us.unwrap_or(0).to_le_bytes());
        out
    }
}

/// `CURSOR_MODE`: 1 while the client draws the pointer itself.
pub(crate) fn cursor_mode_payload(client_draws: bool) -> Vec<u8> {
    vec![u8::from(client_draws)]
}

/// `SELECT_DISPLAY`: the id of the host monitor to capture.
pub(crate) fn select_display_payload(id: u32) -> Vec<u8> {
    id.to_le_bytes().to_vec()
}

fn u16_at(p: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(p.get(at..at + 2)?.try_into().ok()?))
}
fn u32_at(p: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(p.get(at..at + 4)?.try_into().ok()?))
}

pub(crate) fn parse_displays(p: &[u8]) -> Option<Vec<HostDisplay>> {
    let count = *p.first()? as usize;
    let mut at = 1;
    let mut out = Vec::with_capacity(count.min(16));
    for _ in 0..count.min(16) {
        let flags = *p.get(at + 10)?;
        let len = *p.get(at + 11)? as usize;
        let name = std::str::from_utf8(p.get(at + 12..at + 12 + len)?).ok()?;
        out.push(HostDisplay {
            id: u32_at(p, at)?,
            width: u16_at(p, at + 4)?,
            height: u16_at(p, at + 6)?,
            hz: u16_at(p, at + 8)?,
            hdr: flags & 1 != 0,
            active: flags & 2 != 0,
            name: name.to_owned(),
        });
        at += 12 + len;
    }
    Some(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProbeAck {
    pub id: u32,
    pub frame: u32,
    pub input_to_capture_us: u32,
    pub capture_to_send_us: u32,
}

impl ProbeAck {
    pub(crate) fn parse(p: &[u8]) -> Option<Self> {
        Some(Self {
            id: u32_at(p, 0)?,
            frame: u32_at(p, 4)?,
            input_to_capture_us: u32_at(p, 8)?,
            capture_to_send_us: u32_at(p, 12)?,
        })
    }
}

#[derive(Default)]
pub(crate) struct Chunker {
    next: u16,
}

impl Chunker {
    pub(crate) fn split(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.next = self.next.wrapping_add(1);
        let total = bytes.len().div_ceil(CHUNK).max(1);
        (0..total)
            .map(|index| {
                let start = (index * CHUNK).min(bytes.len());
                let end = ((index + 1) * CHUNK).min(bytes.len());
                let mut out = Vec::with_capacity(6 + end - start);
                out.extend(self.next.to_le_bytes());
                out.extend((index as u16).to_le_bytes());
                out.extend((total as u16).to_le_bytes());
                out.extend(&bytes[start..end]);
                out
            })
            .collect()
    }
}

pub(crate) struct Assembler {
    limit: usize,
    transfer: Option<(u16, u16)>,
    next_index: u16,
    data: Vec<u8>,
}

impl Assembler {
    /// For clipboard text.
    pub(crate) fn new() -> Self {
        Self::with_limit(CLIPBOARD_LIMIT)
    }

    pub(crate) fn with_limit(limit: usize) -> Self {
        Self {
            limit,
            transfer: None,
            next_index: 0,
            data: Vec::new(),
        }
    }
    pub(crate) fn push(&mut self, payload: &[u8]) -> Option<Vec<u8>> {
        let (transfer, index, total) = (
            u16_at(payload, 0)?,
            u16_at(payload, 2)?,
            u16_at(payload, 4)?,
        );
        let bytes = &payload[6..];
        if total == 0 || index >= total || bytes.len() > CHUNK {
            return None;
        }
        if index == 0 {
            self.transfer = Some((transfer, total));
            self.next_index = 0;
            self.data.clear();
        }
        if self.transfer != Some((transfer, total)) || index != self.next_index {
            self.transfer = None;
            return None;
        }
        if self.data.len() + bytes.len() > self.limit {
            self.transfer = None;
            self.data = Vec::new();
            return None;
        }
        self.data.extend_from_slice(bytes);
        self.next_index += 1;
        if self.next_index == total {
            self.transfer = None;
            return Some(std::mem::take(&mut self.data));
        }
        None
    }
}

/// Completion times of recent video frames by wire frame number.
#[derive(Default)]
pub(crate) struct FrameLog(pub(crate) VecDeque<(u32, Instant)>);

impl FrameLog {
    pub(crate) fn push(&mut self, frame: u32, at: Instant) {
        if self.0.len() >= 512 {
            self.0.pop_front();
        }
        self.0.push_back((frame, at));
    }
    fn completed(&self, frame: u32) -> Option<Instant> {
        self.0
            .iter()
            .rev()
            .find(|(f, _)| *f == frame)
            .map(|(_, at)| *at)
    }
}

/// Sent probes awaiting the host's answer and the frame it names.
#[derive(Default)]
pub(crate) struct Probes {
    next: u32,
    last: Option<Instant>,
    sent: VecDeque<(u32, Instant)>,
    acked: Vec<(ProbeAck, Instant)>,
}

impl Probes {
    /// A new probe id when sampling allows one now.
    pub(crate) fn start(&mut self, now: Instant) -> Option<u32> {
        if self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < PROBE_INTERVAL)
        {
            return None;
        }
        self.last = Some(now);
        self.next = self.next.wrapping_add(1);
        if self.sent.len() >= 32 {
            self.sent.pop_front();
        }
        self.sent.push_back((self.next, now));
        Some(self.next)
    }
    /// Only answers to probes still waiting count, once each: the list never outgrows `sent`.
    pub(crate) fn acked(&mut self, ack: ProbeAck, now: Instant) {
        if self.sent.iter().any(|(id, _)| *id == ack.id)
            && !self.acked.iter().any(|(known, _)| known.id == ack.id)
        {
            self.acked.push((ack, now));
        }
    }
    /// Whether an answer waits for its frame: only then must the control loop look again.
    pub(crate) fn waiting(&self) -> bool {
        !self.acked.is_empty()
    }

    /// Samples whose frame has arrived. Acks wait up to a second for their frame.
    pub(crate) fn resolve(&mut self, frames: &FrameLog, now: Instant) -> Vec<LatencySample> {
        let mut out = Vec::new();
        let sent = &mut self.sent;
        self.acked.retain(|(ack, received)| {
            let Some(index) = sent.iter().position(|(id, _)| *id == ack.id) else {
                return false;
            };
            if let Some(done) = frames.completed(ack.frame) {
                let (_, at) = sent.remove(index).unwrap();
                out.push(LatencySample {
                    input_to_frame_us: done
                        .saturating_duration_since(at)
                        .as_micros()
                        .min(u128::from(u32::MAX)) as u32,
                    host_input_to_capture_us: ack.input_to_capture_us,
                    host_capture_to_send_us: ack.capture_to_send_us,
                });
                return false;
            }
            now.saturating_duration_since(*received) < Duration::from_secs(1)
        });
        out
    }
}

#[cfg(test)]
mod contract;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_parsers_survive_random_input() {
        use crate::noise::Noise;
        let mut noise = Noise::new(0x5eed_0003);
        for _ in 0..20_000 {
            let bytes = noise.bytes(400);
            if let Some(displays) = parse_displays(&bytes) {
                assert!(displays.len() <= bytes.len());
            }
            let _ = ProbeAck::parse(&bytes);
        }
    }

    #[test]
    fn chunks_round_trip_with_the_host_layout() {
        let text = "Привет, хост 🎮\n".repeat(300);
        let parts = Chunker::default().split(text.as_bytes());
        assert!(parts.len() > 1);
        assert_eq!(&parts[0][..6], &[1, 0, 0, 0, parts.len() as u8, 0]);
        let mut assembler = Assembler::new();
        let mut done = None;
        for part in &parts {
            done = assembler.push(part);
        }
        assert_eq!(done.as_deref(), Some(text.as_bytes()));
        assert_eq!(
            Assembler::new().push(&[1, 0, 1, 0, 2, 0]),
            None,
            "starts mid-transfer"
        );
        assert_eq!(Assembler::new().push(&[1, 0]), None);
    }

    #[test]
    fn displays_and_probe_acks_decode() {
        let mut wire = vec![1];
        wire.extend(2u32.to_le_bytes());
        wire.extend(2560u16.to_le_bytes());
        wire.extend(1600u16.to_le_bytes());
        wire.extend(120u16.to_le_bytes());
        wire.push(0b11);
        wire.push(4);
        wire.extend(b"Mon2");
        assert_eq!(
            parse_displays(&wire),
            Some(vec![HostDisplay {
                id: 2,
                name: "Mon2".into(),
                width: 2560,
                height: 1600,
                hz: 120,
                hdr: true,
                active: true
            }])
        );
        assert_eq!(parse_displays(&wire[..wire.len() - 1]), None);
        let mut ack = Vec::new();
        for v in [7u32, 9, 1000, 2000] {
            ack.extend(v.to_le_bytes());
        }
        assert_eq!(
            ProbeAck::parse(&ack),
            Some(ProbeAck {
                id: 7,
                frame: 9,
                input_to_capture_us: 1000,
                capture_to_send_us: 2000
            })
        );
        assert_eq!(NetworkReport::default().encode().len(), 33);
    }

    #[test]
    fn a_network_report_keeps_the_old_layout_and_appends_the_pipeline() {
        let report = NetworkReport {
            interval_ms: 500,
            expected: 1000,
            lost: 7,
            fec_recovered: 5,
            dropped: 1,
            rtt_us: 4000,
            jitter_us: 300,
            queue_drops: 2,
            decoder: Some(DecoderInterval {
                decoded: 58,
                dropped: 3,
                decode_p95_us: Some(9_500),
            }),
        };
        let wire = report.encode();
        // Older hosts read the first 22 bytes exactly as before.
        assert_eq!(&wire[..2], &500u16.to_le_bytes());
        assert_eq!(&wire[18..22], &300u32.to_le_bytes());
        assert_eq!(&wire[22..24], &2u16.to_le_bytes());
        assert_eq!(wire[24], DECODER_COUNTS | DECODER_TIMES);
        assert_eq!(&wire[25..27], &58u16.to_le_bytes());
        assert_eq!(&wire[27..29], &3u16.to_le_bytes());
        assert_eq!(&wire[29..33], &9_500u32.to_le_bytes());
        // No decoder report: the flags say so, and the fields stay zero.
        let silent = NetworkReport {
            decoder: None,
            ..report
        }
        .encode();
        assert_eq!(silent[24], 0);
        assert_eq!(&silent[25..33], &[0; 8]);
        let untimed = NetworkReport {
            decoder: Some(DecoderInterval {
                decode_p95_us: None,
                ..report.decoder.unwrap()
            }),
            ..report
        }
        .encode();
        assert_eq!(untimed[24], DECODER_COUNTS);
    }

    fn shape(id: u32, width: u16, height: u16) -> Vec<u8> {
        let mut wire = id.to_le_bytes().to_vec();
        for value in [width, height, 0, height - 1] {
            wire.extend(value.to_le_bytes());
        }
        wire.extend(vec![9; 4 * usize::from(width) * usize::from(height)]);
        wire
    }

    #[test]
    fn cursor_shapes_parse_and_states_name_them() {
        let image = CursorImage::parse(&shape(7, 2, 3)).unwrap();
        assert_eq!(
            (image.id, image.width, image.height, image.hot_y),
            (7, 2, 3, 2)
        );
        assert_eq!(image.rgba.len(), 24);
        let wire = shape(7, 2, 3);
        assert!(
            CursorImage::parse(&wire[..wire.len() - 1]).is_none(),
            "short"
        );
        let mut hot = shape(7, 2, 3);
        hot[8] = 2;
        assert!(CursorImage::parse(&hot).is_none(), "hot spot outside");
        assert!(CursorImage::parse(&shape(7, 257, 1)).is_none(), "too wide");

        let mut shapes = CursorShapes::default();
        shapes.insert(image.clone());
        let mut state = vec![0b11];
        state.extend(7u32.to_le_bytes());
        let cursor = shapes.state(&state).unwrap();
        assert!(cursor.visible && cursor.available);
        assert_eq!(cursor.image.as_deref(), Some(&image));
        state[0] = 0;
        state[1] = 8;
        let unknown = shapes.state(&state).unwrap();
        assert!(!unknown.visible && !unknown.available && unknown.image.is_none());
        assert!(shapes.state(&state[..4]).is_none());
    }

    #[test]
    fn cursor_shapes_keep_the_recently_used_ones() {
        let mut shapes = CursorShapes::default();
        for id in 0..CursorShapes::KEPT as u32 {
            shapes.insert(CursorImage::parse(&shape(id, 1, 1)).unwrap());
        }
        assert!(shapes.get(0).is_some(), "using a shape keeps it");
        shapes.insert(CursorImage::parse(&shape(1000, 1, 1)).unwrap());
        assert!(shapes.get(0).is_some());
        assert!(shapes.get(1).is_none(), "the least recently used one goes");
        let mut assembler = Assembler::with_limit(CURSOR_LIMIT);
        let wire = shape(5, 256, 256);
        let mut done = None;
        for part in Chunker::default().split(&wire) {
            done = assembler.push(&part);
        }
        assert_eq!(
            done.as_deref(),
            Some(wire.as_slice()),
            "the largest shape fits"
        );
    }

    #[test]
    fn probes_are_sampled_and_resolve_when_their_frame_completes() {
        let t0 = Instant::now();
        let ms = |v| t0 + Duration::from_millis(v);
        let mut probes = Probes::default();
        let id = probes.start(ms(0)).unwrap();
        assert_eq!(probes.start(ms(50)), None, "sampled");
        let mut frames = FrameLog::default();
        let ack = ProbeAck {
            id,
            frame: 42,
            input_to_capture_us: 8000,
            capture_to_send_us: 3000,
        };
        probes.acked(ack, ms(20));
        assert!(
            probes.resolve(&frames, ms(21)).is_empty(),
            "frame not complete yet"
        );
        frames.push(42, ms(25));
        assert_eq!(
            probes.resolve(&frames, ms(26)),
            vec![LatencySample {
                input_to_frame_us: 25_000,
                host_input_to_capture_us: 8000,
                host_capture_to_send_us: 3000
            }]
        );
        let late = probes.start(ms(200)).unwrap();
        probes.acked(ProbeAck { id: late, ..ack }, ms(210));
        assert!(probes.resolve(&FrameLog::default(), ms(1300)).is_empty());
        assert!(probes.acked.is_empty(), "an ack without its frame expires");
    }
}
