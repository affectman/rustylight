//! The GameStream side of the control channel: how a message is sealed for the host and opened
//! from it, and what the host's messages mean.
use super::Extensions;
use crate::{
    Event, HdrMode, HostTermination,
    extensions::{
        self as ext, Assembler, CursorImage, CursorShapes, DecoderInterval, NetworkReport, Probes,
    },
    input::Message,
    metrics::Counters,
    rtsp::nonce,
};
use anyhow::{Result, anyhow};
use ring::aead::{Aad, LessSafeKey, Tag};
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

/// A message from the host: its sequence under the session key, its kind and its body.
pub(super) type HostMessage = (u32, u16, Vec<u8>);

pub(super) fn seal(key: &LessSafeKey, sequence: u32, message: &Message) -> Result<Vec<u8>> {
    let mut text = Vec::with_capacity(4 + message.payload.len());
    text.extend(message.kind.to_le_bytes());
    text.extend(u16::try_from(message.payload.len())?.to_le_bytes());
    text.extend(&message.payload);
    let tag = key
        .seal_in_place_separate_tag(nonce(sequence, b"CC"), Aad::empty(), &mut text)
        .map_err(|_| anyhow!("control encryption failed"))?;
    let mut outer = Vec::with_capacity(24 + text.len());
    outer.extend(1u16.to_le_bytes());
    outer.extend((20 + u16::try_from(text.len())?).to_le_bytes());
    outer.extend(sequence.to_le_bytes());
    outer.extend(tag.as_ref());
    outer.extend(text);
    Ok(outer)
}

/// Opens what the host sealed. Bytes that do not authenticate are nobody's message.
pub(super) fn host_message(key: &LessSafeKey, wire: &[u8]) -> Option<HostMessage> {
    if wire.len() < 28
        || wire[..2] != [1, 0]
        || usize::from(u16::from_le_bytes(wire[2..4].try_into().ok()?)) + 4 != wire.len()
    {
        return None;
    }
    let sequence = u32::from_le_bytes(wire[4..8].try_into().ok()?);
    let mut body = wire[24..].to_vec();
    let tag = Tag::from(<[u8; 16]>::try_from(&wire[8..24]).ok()?);
    let data = key
        .open_in_place_separate_tag(nonce(sequence, b"HC"), Aad::empty(), tag, &mut body, 0..)
        .ok()?;
    if usize::from(u16::from_le_bytes(data[2..4].try_into().ok()?)) + 4 != data.len() {
        return None;
    }
    Some((
        sequence,
        u16::from_le_bytes(data[..2].try_into().ok()?),
        body,
    ))
}

pub(super) fn feedback(kind: u16, body: &[u8]) -> Option<Event> {
    let word = |offset| {
        Some(u16::from_le_bytes(
            body.get(offset..offset + 2)?.try_into().ok()?,
        ))
    };
    let slot = |offset| u8::try_from(word(offset)?).ok().filter(|&n| n < 16);
    match (kind, body.len()) {
        (0x010e, _) => HdrMode::from_control(body).map(Event::HdrMode),
        (0x010b, 10) => Some(Event::GamepadRumble {
            slot: slot(4)?,
            low: word(6)?,
            high: word(8)?,
        }),
        (0x5500, 6) => Some(Event::GamepadTriggerRumble {
            slot: slot(0)?,
            left: word(2)?,
            right: word(4)?,
        }),
        (0x5501, 5) if matches!(body[4], 1 | 2) => Some(Event::GamepadMotionRequest {
            slot: slot(0)?,
            rate_hz: word(2)?,
            sensor: body[4],
        }),
        (0x5502, 5) => Some(Event::GamepadLed {
            slot: slot(0)?,
            rgb: body[2..].try_into().ok()?,
        }),
        (0x5503, 25) => {
            // Flags, both effect types, then both sets of parameters: left before right.
            let effect = |flag: u8, side: usize| {
                let mut effect = [body[3 + side]; 11];
                effect[1..].copy_from_slice(&body[5 + 10 * side..15 + 10 * side]);
                (body[2] & flag != 0).then_some(effect)
            };
            Some(Event::GamepadTriggerEffects {
                slot: slot(0)?,
                left: effect(0x08, 0),
                right: effect(0x04, 1),
            })
        }
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Replay {
    highest: u32,
    seen: u64,
}

impl Replay {
    pub(super) fn accept(&mut self, seq: u32) -> bool {
        if seq > self.highest {
            self.seen = self.seen.checked_shl(seq - self.highest).unwrap_or(0);
            self.highest = seq;
        }
        let Some(bit) = 1u64.checked_shl(self.highest - seq) else {
            return false;
        };
        let accepted = self.seen & bit == 0;
        self.seen |= bit;
        accepted
    }
}

/// `0x0301`: the host stops referring to frames `first..=last` and sends a recovery frame
/// (type 5). The 24-byte payload is moonlight-common-c's `SS_RFI_REQUEST`, which Sunshine
/// reads as two `u64` and Rustyshine as three `u64` with a zero third word.
pub(super) fn invalidate_references(first: u32, last: u32) -> Message {
    let mut payload = Vec::with_capacity(24);
    payload.extend(u64::from(first).to_le_bytes());
    payload.extend(u64::from(last).to_le_bytes());
    payload.extend(0u64.to_le_bytes());
    Message {
        kind: 0x0301,
        payload,
    }
}

/// Counter values at the previous network report.
#[derive(Default)]
pub(super) struct ReportBase {
    expected: u64,
    received: u64,
    fec: u64,
    drops: u64,
    queue_drops: u64,
    decoded: u64,
    decoder_drops: u64,
}

/// A count over one interval, as the wire's 16 bits hold it.
fn interval_u16(now: u64, before: u64) -> u16 {
    now.saturating_sub(before).min(u64::from(u16::MAX)) as u16
}

/// What the stream measured since the last report, for the host's adaptive bitrate.
pub(super) fn network_report(
    metrics: &Counters,
    base: &mut ReportBase,
    interval: Duration,
) -> Message {
    let snapshot = metrics.snapshot();
    let decoder = metrics.take_decoder();
    let expected = snapshot
        .video_packets_expected
        .saturating_sub(base.expected);
    let received = snapshot
        .video_packets_received
        .saturating_sub(base.received);
    let report = NetworkReport {
        interval_ms: interval.as_millis().min(u128::from(u16::MAX)) as u16,
        expected: expected.min(u64::from(u32::MAX)) as u32,
        lost: expected.saturating_sub(received).min(u64::from(u32::MAX)) as u32,
        fec_recovered: snapshot
            .video_fec_repaired
            .saturating_sub(base.fec)
            .min(u64::from(u16::MAX)) as u16,
        dropped: snapshot
            .video_network_drops
            .saturating_sub(base.drops)
            .min(u64::from(u16::MAX)) as u16,
        rtt_us: snapshot
            .control_rtt_us
            .unwrap_or(0)
            .min(u64::from(u32::MAX)) as u32,
        jitter_us: snapshot
            .control_jitter_us
            .unwrap_or(0)
            .min(u64::from(u32::MAX)) as u32,
        queue_drops: interval_u16(snapshot.video_queue_drops, base.queue_drops),
        decoder: decoder.map(|totals| DecoderInterval {
            decoded: interval_u16(totals.decoded, base.decoded),
            dropped: interval_u16(totals.dropped, base.decoder_drops),
            decode_p95_us: totals.decode_p95_us,
        }),
    };
    *base = ReportBase {
        expected: snapshot.video_packets_expected,
        received: snapshot.video_packets_received,
        fec: snapshot.video_fec_repaired,
        drops: snapshot.video_network_drops,
        queue_drops: snapshot.video_queue_drops,
        decoded: decoder.map_or(base.decoded, |totals| totals.decoded),
        decoder_drops: decoder.map_or(base.decoder_drops, |totals| totals.dropped),
    };
    Message {
        kind: ext::NETWORK_REPORT,
        payload: report.encode(),
    }
}

/// What the client remembers of the host's messages: which were seen, the clipboard text being
/// put together and the latency probes waiting for their answer.
pub(super) struct Conversation {
    pub(super) replay: Replay,
    clipboard: Assembler,
    pub(super) probes: Probes,
    /// The pointer shape being put together, and the shapes the host sent.
    cursor: Assembler,
    shapes: CursorShapes,
}

impl Conversation {
    pub(super) fn new() -> Self {
        Self {
            replay: Replay::default(),
            clipboard: Assembler::new(),
            probes: Probes::default(),
            cursor: Assembler::with_limit(ext::CURSOR_LIMIT),
            shapes: CursorShapes::default(),
        }
    }

    /// A host extension message within the negotiated mask.
    fn extension(&mut self, kind: u16, body: &[u8], ext: &Extensions) -> Option<Event> {
        let now = Instant::now();
        match kind {
            ext::BITRATE_CHANGED if ext.mask & ext::ADAPTIVE_BITRATE != 0 => Some(
                Event::HostBitrate(u32::from_le_bytes(body.get(..4)?.try_into().ok()?)),
            ),
            ext::CLIPBOARD_TEXT if ext.mask & ext::CLIPBOARD != 0 => self
                .clipboard
                .push(body)
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .map(Event::Clipboard),
            ext::PROBE_ACK if ext.mask & ext::LATENCY_PROBE != 0 => {
                self.probes.acked(ext::ProbeAck::parse(body)?, now);
                None
            }
            ext::SESSION_MOVED if ext.mask & ext::SESSION_TAKEOVER != 0 => {
                (!ext.moved.swap(true, Ordering::AcqRel)).then_some(Event::SessionMoved)
            }
            ext::DISPLAYS if ext.mask & ext::DISPLAY_SELECT != 0 => {
                ext::parse_displays(body).map(Event::Displays)
            }
            ext::CURSOR_SHAPE if ext.mask & ext::CLIENT_CURSOR != 0 => {
                if let Some(image) = self
                    .cursor
                    .push(body)
                    .and_then(|bytes| CursorImage::parse(&bytes))
                {
                    self.shapes.insert(image);
                }
                None
            }
            ext::CURSOR_STATE if ext.mask & ext::CLIENT_CURSOR != 0 => {
                self.shapes.state(body).map(Event::HostCursor)
            }
            _ => None,
        }
    }

    /// Acts on a message the transport delivered, unless it was seen before. Returns whether it
    /// was new: a new message shows the session is alive. The host's termination ends it.
    pub(super) fn dispatch(
        &mut self,
        (sequence, kind, body): HostMessage,
        metrics: &Counters,
        report: &impl Fn(Event),
        ext: &Extensions,
    ) -> Result<bool> {
        if !self.replay.accept(sequence) {
            return Ok(false);
        }
        if let Some(event) = feedback(kind, &body[4..]) {
            report(event);
        }
        if let Some(event) = self.extension(kind, &body[4..], ext) {
            if let Event::HostBitrate(kbps) = event {
                metrics
                    .host_bitrate_kbps
                    .store(u64::from(kbps), Ordering::Relaxed);
            }
            report(event);
        }
        if kind == 0x0109 {
            let frames_seen = metrics.video_complete.load(Ordering::Relaxed) > 0;
            return Err(
                HostTermination::from_code(HostTermination::code(&body[4..]), frames_seen).into(),
            );
        }
        Ok(true)
    }
}
