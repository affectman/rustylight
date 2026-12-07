//! The ENet side of the control channel: one peer, the connect handshake, reliable delivery in
//! order on two channels, fragments, acknowledgements and the retransmission timer.
//!
//! Nothing here knows what the messages mean. The caller passes `open`, which turns the bytes of
//! a reliable command into a message or rejects them, and `deliver`, which receives the
//! messages in order. Bytes `open` rejects are never acknowledged as delivered, so only
//! authenticated payloads move the delivery cursor.
use crate::{
    metrics::Counters,
    transport::{udp_peer_not_ready, udp_retry},
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    collections::{BTreeMap, VecDeque},
    net::UdpSocket,
    time::{Duration, Instant},
};

/// Reliable messages in flight. Rustyshine's receive window is 128; Sunshine's ENet allows more.
const WINDOW: u16 = 128;
const RECEIVE_WINDOW: u16 = 128;
const MAX_CONTROL_WIRE: usize = u16::MAX as usize + 4;
/// Retransmission timeout before the first RTT sample, and its bounds (RFC 6298 style).
pub(super) const INITIAL_RTO: Duration = Duration::from_millis(100);
pub(super) const MIN_RTO: Duration = Duration::from_millis(40);
pub(super) const MAX_RTO: Duration = Duration::from_secs(1);
/// A reliable message unacknowledged this long ends the session, as ENet's peer timeout does
/// in Moonlight. A short Wi-Fi stall is ridden out instead of forcing a resume.
const ACK_TIMEOUT: Duration = Duration::from_secs(10);
/// The connect handshake keeps its own, shorter budget.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(4);
/// An ENet DISCONNECT is not authenticated. It ends the session only if no authenticated host
/// message follows within this time; a real stop sends its 0x0109 first.
pub(super) const DISCONNECT_GRACE: Duration = Duration::from_secs(1);
/// A fragmented message not complete by then is dropped, so stray fragments cannot hold the
/// few assembly slots forever (the host retransmits a real message anyway).
const FRAGMENT_TTL: Duration = Duration::from_secs(10);

/// Size of an ENet command at the start of `command`, including its data, when the header can be
/// read. Commands Rustylight does not act on are skipped by this size instead of dropping the
/// rest of the datagram, which may still hold acknowledgements and host messages.
pub(super) fn command_size(command: &[u8]) -> Option<usize> {
    let data = |at: usize| {
        Some(usize::from(u16::from_be_bytes(
            command.get(at..at + 2)?.try_into().ok()?,
        )))
    };
    Some(match command.first()? & 15 {
        1 => 8,
        2 => 48,
        3 => 44,
        4 => 8,
        5 => 4,
        6 => 6 + data(4)?,
        7 | 9 => 8 + data(6)?,
        8 | 12 => 24 + data(6)?,
        10 => 12,
        11 => 16,
        _ => return None,
    })
}

pub(super) fn timed_out(e: &std::io::Error) -> bool {
    udp_retry(e)
}

pub(super) struct Pending {
    pub(super) seq: u16,
    pub(super) wire: Vec<u8>,
    pub(super) first: Instant,
    /// Recent transmissions as (header timestamp, when). The ACK echoes the timestamp of the
    /// datagram it answers, so the RTT is exact even after a retransmission.
    pub(super) sends: Vec<(u16, Instant)>,
    pub(super) retries: u32,
    pub(super) due: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Fragment {
    first: u16,
    count: usize,
    total: usize,
}

struct FragmentAssembly {
    header: Fragment,
    parts: Vec<Option<(usize, Vec<u8>)>>,
    received_bytes: usize,
    received_parts: usize,
    started: Instant,
}

/// A message that arrived ahead of its turn, or is about to be delivered.
struct Reliable<M> {
    message: M,
    last: u16,
    ack: u16,
    sent: [u8; 2],
}

struct IncomingChannel<M> {
    delivered: u16,
    waiting: BTreeMap<u16, Reliable<M>>,
    assembling: BTreeMap<u16, FragmentAssembly>,
}

impl<M> Default for IncomingChannel<M> {
    fn default() -> Self {
        Self {
            delivered: 0,
            waiting: BTreeMap::new(),
            assembling: BTreeMap::new(),
        }
    }
}

impl FragmentAssembly {
    fn new(header: Fragment) -> Self {
        Self {
            header,
            parts: vec![None; header.count],
            received_bytes: 0,
            received_parts: 0,
            started: Instant::now(),
        }
    }

    fn add(&mut self, index: usize, offset: usize, bytes: &[u8]) -> bool {
        if self.parts[index].is_none() {
            if self.received_bytes + bytes.len() > self.header.total {
                return false;
            }
            self.parts[index] = Some((offset, bytes.to_vec()));
            self.received_parts += 1;
            self.received_bytes += bytes.len();
        }
        true
    }

    /// The whole payload, when every part is there and they join without gaps.
    fn bytes(self) -> Option<Vec<u8>> {
        let mut bytes = Vec::with_capacity(self.header.total);
        for part in self.parts {
            let (offset, part) = part?;
            if offset != bytes.len() {
                return None;
            }
            bytes.extend(part);
        }
        (bytes.len() == self.header.total).then_some(bytes)
    }
}

pub(super) fn fragment(command: &[u8], sequence: u16) -> Option<(Fragment, usize, &[u8])> {
    let len = usize::from(u16::from_be_bytes(command.get(6..8)?.try_into().ok()?));
    let first = u16::from_be_bytes(command[4..6].try_into().ok()?);
    let field = |at| Some(u32::from_be_bytes(command.get(at..at + 4)?.try_into().ok()?) as usize);
    let count = field(8)?;
    let index = field(12)?;
    let total = field(16)?;
    let offset = field(20)?;
    let consumed = 24 + len;
    let bytes = command.get(24..consumed)?;
    if !(1..=usize::from(RECEIVE_WINDOW)).contains(&count)
        || index >= count
        || usize::from(sequence.wrapping_sub(first)) != index
        || !(28..=MAX_CONTROL_WIRE).contains(&total)
        || len == 0
        || offset.checked_add(len)? > total
    {
        return None;
    }
    Some((
        Fragment {
            first,
            count,
            total,
        },
        offset,
        bytes,
    ))
}

/// One ENet peer over a connected UDP socket. `M` is what the caller makes of a reliable
/// command's bytes.
pub(super) struct Enet<M> {
    pub(super) socket: UdpSocket,
    connect_id: [u8; 4],
    peer: u16,
    incoming: u16,
    pub(super) out_seq: u16,
    pub(super) pending: VecDeque<Pending>,
    pub(super) clock: Instant,
    channels: [IncomingChannel<M>; 2],
    unsequenced: u16,
    /// When an ENet DISCONNECT arrived with no accepted host message since.
    pub(super) disconnect_hint: Option<Instant>,
    pub(super) srtt: Option<Duration>,
    rttvar: Duration,
}

/// Send one datagram. A send that only failed for now counts as lost on the wire: reliable
/// data goes again on retransmission, as after any other loss.
fn transmit(socket: &UdpSocket, datagram: &[u8]) -> std::io::Result<()> {
    match socket.send(datagram) {
        Err(error) if udp_retry(&error) => Ok(()),
        other => other.map(drop),
    }
}

impl<M> Enet<M> {
    /// A peer that has not shaken hands: [`Self::connect`] and the tests start from it.
    pub(super) fn over(socket: UdpSocket) -> Self {
        Self {
            socket,
            connect_id: [0; 4],
            peer: 0,
            incoming: 0,
            out_seq: 0,
            pending: VecDeque::new(),
            clock: Instant::now(),
            channels: Default::default(),
            unsequenced: 0,
            disconnect_hint: None,
            srtt: None,
            rttvar: Duration::ZERO,
        }
    }

    pub(super) fn connect(
        socket: UdpSocket,
        word: u32,
        deadline: Option<Instant>,
        live: &dyn Fn() -> bool,
    ) -> Result<Self> {
        let mut id = [0; 4];
        SystemRandom::new()
            .fill(&mut id)
            .map_err(|_| anyhow!("OS RNG unavailable"))?;
        let mut client = Self::over(socket);
        client.connect_id = id;
        let mut packet = [0; 52];
        packet[..12].copy_from_slice(&[0x8f, 0xff, 0, 0, 0x82, 255, 0, 1, 0, 0, 255, 255]);
        packet[12..16].copy_from_slice(&1400u32.to_be_bytes());
        packet[16..20].copy_from_slice(&65536u32.to_be_bytes());
        packet[20..24].copy_from_slice(&1u32.to_be_bytes());
        packet[32..36].copy_from_slice(&5000u32.to_be_bytes());
        packet[36..40].copy_from_slice(&2u32.to_be_bytes());
        packet[40..44].copy_from_slice(&2u32.to_be_bytes());
        packet[44..48].copy_from_slice(&id);
        packet[48..].copy_from_slice(&word.to_be_bytes());
        let limit = Instant::now() + HANDSHAKE_TIMEOUT;
        let deadline = deadline.map_or(limit, |deadline| deadline.min(limit));
        let mut buf = [0; 1500];
        let mut startup_error = None;
        while let Some(remaining) = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
        {
            ensure!(live(), "control handshake cancelled");
            client
                .socket
                .set_read_timeout(Some(remaining.min(Duration::from_millis(250))))?;
            let received = client
                .socket
                .send(&packet)
                .and_then(|_| client.socket.recv(&mut buf));
            match received {
                Ok(n) if client.is_verify(&buf[..n]) => {
                    ensure!(live(), "control handshake cancelled");
                    client.peer =
                        u16::from_be_bytes([buf[8], buf[9]]) | (u16::from(buf[11] & 3) << 12);
                    client.incoming = u16::from(buf[10] & 3) << 12;
                    client.ack(255, 1, [buf[2], buf[3]])?;
                    client
                        .socket
                        .set_read_timeout(Some(Duration::from_millis(3)))?;
                    return Ok(client);
                }
                Ok(_) => {}
                Err(e) if timed_out(&e) => {}
                Err(e) if udp_peer_not_ready(&e) => {
                    // The host may bind its ENet port after answering RTSP PLAY.
                    startup_error = Some(e);
                    std::thread::sleep(
                        deadline
                            .saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(25)),
                    );
                }
                Err(e) => return Err(e.into()),
            }
        }
        if let Some(error) = startup_error {
            return Err(error).context("host control port did not become ready");
        }
        bail!("control handshake timed out")
    }

    fn is_verify(&self, bytes: &[u8]) -> bool {
        bytes.len() == 48
            && bytes[0] & 0x80 != 0
            && bytes[4..8] == [0x83, 255, 0, 1]
            && bytes[44..48] == self.connect_id
            && u16::from_be_bytes([bytes[8], bytes[9]]) < 4095
    }

    fn ack(&self, channel: u8, seq: u16, sent: [u8; 2]) -> Result<()> {
        let mut ack = [0; 10];
        ack[..2].copy_from_slice(&self.peer.to_be_bytes());
        ack[2] = 1;
        ack[3] = channel;
        ack[4..6].copy_from_slice(&seq.to_be_bytes());
        ack[6..8].copy_from_slice(&seq.to_be_bytes());
        ack[8..].copy_from_slice(&sent);
        transmit(&self.socket, &ack)?;
        Ok(())
    }

    pub(super) fn window_open(&self) -> bool {
        self.window_has_room(0)
    }

    pub(super) fn window_has_room(&self, reserve: u16) -> bool {
        self.pending
            .front()
            .is_none_or(|p| self.out_seq.wrapping_sub(p.seq) < WINDOW - 1 - reserve)
    }

    /// Sends `wire` on the reliable channel and keeps it until it is acknowledged.
    pub(super) fn send_reliable(&mut self, wire: &[u8]) -> Result<()> {
        self.out_seq = self.out_seq.wrapping_add(1);
        let stamp = self.clock.elapsed().as_millis() as u16;
        let mut datagram = Vec::with_capacity(10 + wire.len());
        datagram.extend((self.peer | 0x8000).to_be_bytes());
        datagram.extend(stamp.to_be_bytes());
        datagram.extend([0x86, 0]);
        datagram.extend(self.out_seq.to_be_bytes());
        datagram.extend(u16::try_from(wire.len())?.to_be_bytes());
        datagram.extend(wire);
        transmit(&self.socket, &datagram)?;
        let now = Instant::now();
        self.pending.push_back(Pending {
            seq: self.out_seq,
            wire: datagram,
            first: now,
            sends: vec![(stamp, now)],
            retries: 0,
            due: now + self.rto(),
        });
        Ok(())
    }

    /// The retransmission timeout: SRTT + 4 RTTVAR, bounded.
    pub(super) fn rto(&self) -> Duration {
        self.srtt.map_or(INITIAL_RTO, |srtt| {
            (srtt + 4 * self.rttvar).clamp(MIN_RTO, MAX_RTO)
        })
    }

    pub(super) fn sample_rtt(&mut self, rtt: Duration) {
        match self.srtt {
            None => {
                self.srtt = Some(rtt);
                self.rttvar = rtt / 2;
            }
            Some(srtt) => {
                self.rttvar = (self.rttvar * 3 + srtt.abs_diff(rtt)) / 4;
                self.srtt = Some((srtt * 7 + rtt) / 8);
            }
        }
    }

    /// Best-effort delivery (ENet SEND_UNSEQUENCED): nothing is kept and nothing is repeated.
    pub(super) fn send_unsequenced(&mut self, wire: &[u8]) -> Result<()> {
        self.unsequenced = self.unsequenced.wrapping_add(1);
        let mut datagram = Vec::with_capacity(12 + wire.len());
        datagram.extend((self.peer | 0x8000).to_be_bytes());
        datagram.extend((self.clock.elapsed().as_millis() as u16).to_be_bytes());
        datagram.extend([0x09, 0]);
        datagram.extend(self.out_seq.to_be_bytes());
        datagram.extend(self.unsequenced.to_be_bytes());
        datagram.extend((wire.len() as u16).to_be_bytes());
        datagram.extend(wire);
        transmit(&self.socket, &datagram)?;
        Ok(())
    }

    /// Checked on every pass, so a host that went quiet after its DISCONNECT is noticed too.
    pub(super) fn check_disconnect(&self) -> Result<()> {
        if self
            .disconnect_hint
            .is_some_and(|since| since.elapsed() >= DISCONNECT_GRACE)
        {
            bail!("the host closed the control connection");
        }
        Ok(())
    }

    /// When the earliest unacknowledged message is due again.
    pub(super) fn next_retry(&self) -> Option<Instant> {
        self.pending.iter().map(|entry| entry.due).min()
    }

    /// Tells the host this peer is leaving.
    pub(super) fn disconnect(&self) -> Result<()> {
        let mut disconnect = [0u8; 10];
        disconnect[..2].copy_from_slice(&self.peer.to_be_bytes());
        disconnect[2..6].copy_from_slice(&[0x44, 255, 0, 2]);
        transmit(&self.socket, &disconnect)?;
        Ok(())
    }

    /// One datagram from the host: acknowledgements, keep-alives, and reliable commands whose
    /// bytes `open` accepts, handed to `deliver` in order. `deliver` says whether the message
    /// was a new one; a new message shows the session is alive despite a DISCONNECT.
    pub(super) fn handle(
        &mut self,
        packet: &[u8],
        metrics: &Counters,
        open: impl Fn(&[u8]) -> Option<M>,
        mut deliver: impl FnMut(M) -> Result<bool>,
    ) -> Result<()> {
        if packet.len() < 6 {
            return Ok(());
        }
        if self.is_verify(packet) {
            return self.ack(255, 1, [packet[2], packet[3]]);
        }
        let header = u16::from_be_bytes([packet[0], packet[1]]);
        if header & 0x7fff != self.incoming {
            return Ok(());
        }
        let timed = header & 0x8000 != 0;
        let sent = [packet[2], packet[3]];
        let mut pos = if timed { 4 } else { 2 };
        while let Some(c) = packet.get(pos..).filter(|c| c.len() >= 4) {
            match c[0] & 15 {
                1 if c.len() >= 8 => {
                    if c[1] == 0 {
                        self.acknowledged(
                            u16::from_be_bytes([c[4], c[5]]),
                            u16::from_be_bytes([c[6], c[7]]),
                            metrics,
                        );
                    }
                    pos += 8;
                }
                kind @ (5 | 10 | 11) if timed && c[1] == 255 => {
                    let size = match kind {
                        5 => 4,   // ENet PING
                        10 => 12, // ENet BANDWIDTH_LIMIT
                        _ => 16,  // ENet THROTTLE_CONFIGURE
                    };
                    if c.len() < size {
                        break;
                    }
                    if c[0] & 0x80 != 0 {
                        self.ack(c[1], u16::from_be_bytes([c[2], c[3]]), sent)?;
                    }
                    pos += size;
                }
                6 if timed && c[1] < 2 && c.len() >= 6 => {
                    let len = usize::from(u16::from_be_bytes([c[4], c[5]]));
                    let Some(data) = c.get(6..6 + len) else {
                        break;
                    };
                    if let Some(message) = open(data) {
                        let sequence = u16::from_be_bytes([c[2], c[3]]);
                        self.receive_reliable(
                            c[1],
                            sequence,
                            Reliable {
                                message,
                                last: sequence,
                                ack: sequence,
                                sent,
                            },
                            &mut deliver,
                        )?;
                    }
                    pos += 6 + len;
                }
                8 if timed && c[1] < 2 => {
                    let seq = u16::from_be_bytes([c[2], c[3]]);
                    let Some((header, offset, bytes)) = fragment(c, seq) else {
                        break;
                    };
                    self.receive_fragment(
                        c[1],
                        seq,
                        sent,
                        (header, offset, bytes),
                        &open,
                        &mut deliver,
                    )?;
                    pos += 24 + bytes.len();
                }
                _ => {
                    // Anything else is skipped by its size and acknowledged if the host asked.
                    let Some(size) = command_size(c).filter(|&size| size <= c.len()) else {
                        break;
                    };
                    if timed && c[0] & 0x80 != 0 {
                        self.ack(c[1], u16::from_be_bytes([c[2], c[3]]), sent)?;
                    }
                    if c[0] & 15 == 4 {
                        // An accepted termination or the ACK timeout confirms the stop.
                        self.disconnect_hint.get_or_insert_with(Instant::now);
                    }
                    pos += size;
                }
            }
        }
        Ok(())
    }

    /// The host acknowledged the reliable message `seq`, echoing the timestamp of the
    /// transmission it answers.
    fn acknowledged(&mut self, seq: u16, echo: u16, metrics: &Counters) {
        if let Some(index) = self.pending.iter().position(|p| p.seq == seq)
            && let Some(pending) = self.pending.remove(index)
            && let Some(&(_, sent)) = pending.sends.iter().rev().find(|(stamp, _)| *stamp == echo)
        {
            let rtt = sent.elapsed();
            self.sample_rtt(rtt);
            metrics.control_ack(rtt);
        }
    }

    /// One fragment of a long reliable message.
    fn receive_fragment(
        &mut self,
        channel: u8,
        seq: u16,
        sent: [u8; 2],
        (header, offset, bytes): (Fragment, usize, &[u8]),
        open: &impl Fn(&[u8]) -> Option<M>,
        deliver: &mut impl FnMut(M) -> Result<bool>,
    ) -> Result<()> {
        let state = &mut self.channels[usize::from(channel)];
        state
            .assembling
            .retain(|_, assembly| assembly.started.elapsed() < FRAGMENT_TTL);
        let distance = header.first.wrapping_sub(state.delivered);
        if distance == 0 || distance > 0x8000 {
            self.ack(channel, seq, sent)?;
        } else if usize::from(distance) + header.count - 1 <= usize::from(RECEIVE_WINDOW)
            && !state.waiting.contains_key(&header.first)
            && (state.assembling.len() < 4 || state.assembling.contains_key(&header.first))
        {
            let assembly = state
                .assembling
                .entry(header.first)
                .or_insert_with(|| FragmentAssembly::new(header));
            let index = usize::from(seq.wrapping_sub(header.first));
            if assembly.header == header && assembly.add(index, offset, bytes) {
                if assembly.received_parts == header.count {
                    let assembly = state
                        .assembling
                        .remove(&header.first)
                        .expect("complete assembly exists");
                    if let Some(message) = assembly.bytes().and_then(|bytes| open(&bytes)) {
                        let last = header.first.wrapping_add((header.count - 1) as u16);
                        self.receive_reliable(
                            channel,
                            header.first,
                            Reliable {
                                message,
                                last,
                                ack: seq,
                                sent,
                            },
                            deliver,
                        )?;
                    }
                } else {
                    // ENet can require these ACKs before sending the rest of the message.
                    // Only a complete accepted payload advances the delivery cursor.
                    self.ack(channel, seq, sent)?;
                }
            }
        }
        Ok(())
    }

    fn receive_reliable(
        &mut self,
        channel: u8,
        sequence: u16,
        part: Reliable<M>,
        deliver: &mut impl FnMut(M) -> Result<bool>,
    ) -> Result<()> {
        let index = usize::from(channel);
        let state = &mut self.channels[index];
        let distance = sequence.wrapping_sub(state.delivered);
        if distance == 0 || distance > 0x8000 {
            return self.ack(channel, part.ack, part.sent);
        }
        if distance > RECEIVE_WINDOW {
            return Ok(());
        }
        if distance > 1 {
            state.waiting.insert(sequence, part);
            return Ok(());
        }
        let mut next = Some(part);
        while let Some(part) = next {
            let state = &mut self.channels[index];
            state.delivered = part.last;
            let result = deliver(part.message);
            // The caller publishes HDR and handoff before the host can react to the ACK.
            self.ack(channel, part.ack, part.sent)?;
            if result? {
                self.disconnect_hint = None;
            }
            next = self.channels[index]
                .waiting
                .remove(&part.last.wrapping_add(1));
        }
        Ok(())
    }

    /// Sends again what is due and gives up on a message the host never acknowledged.
    pub(super) fn retry(&mut self) -> Result<()> {
        let now = Instant::now();
        let stamp = self.clock.elapsed().as_millis() as u16;
        let rto = self.rto();
        for entry in &mut self.pending {
            ensure!(
                now.duration_since(entry.first) < ACK_TIMEOUT,
                "control acknowledgements timed out"
            );
            if now >= entry.due {
                entry.wire[2..4].copy_from_slice(&stamp.to_be_bytes());
                transmit(&self.socket, &entry.wire)?;
                if entry.sends.len() >= 4 {
                    entry.sends.remove(0);
                }
                entry.sends.push((stamp, now));
                entry.retries += 1;
                // Exponential backoff, so a stalled link is not flooded.
                entry.due = now + (rto * 2u32.pow(entry.retries.min(5))).min(MAX_RTO);
            }
        }
        Ok(())
    }
}
