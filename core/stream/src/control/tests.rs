use super::{
    enet::{DISCONNECT_GRACE, Enet, INITIAL_RTO, MAX_RTO, MIN_RTO, Pending, fragment},
    wire::{Replay, feedback, host_message},
    *,
};
use crate::{HostTermination, extensions::Chunker, rtsp::nonce};
use anyhow::ensure;
use ring::aead::Aad;

/// Random datagrams and commands never panic the control channel's parsers.
#[test]
fn control_parsers_survive_random_input() {
    use crate::noise::Noise;
    let key =
        LessSafeKey::new(ring::aead::UnboundKey::new(&ring::aead::AES_128_GCM, &[3; 16]).unwrap());
    let mut noise = Noise::new(0x5eed_0002);
    let mut previous = Vec::new();
    for _ in 0..20_000 {
        let bytes = if noise.below(2) == 0 {
            noise.bytes(300)
        } else {
            noise.mutate(&previous)
        };
        if let Some((_, used, rest)) = fragment(&bytes, noise.next() as u16) {
            assert!(used <= bytes.len() && rest.len() <= bytes.len());
        }
        let _ = host_message(&key, &bytes);
        previous = bytes;
    }
}

#[test]
fn reliable_enet_ping_does_not_hide_a_coalesced_ack() -> Result<()> {
    let peer = UdpSocket::bind("127.0.0.1:0")?;
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    socket.connect(peer.local_addr()?)?;
    peer.connect(socket.local_addr()?)?;
    peer.set_read_timeout(Some(Duration::from_secs(1)))?;
    socket.set_read_timeout(Some(Duration::from_secs(1)))?;
    let now = Instant::now();
    let mut client = {
        let mut control = Control::over(Enet::over(socket), &[0x26; 16]);
        control.enet.out_seq = 1;
        control.enet.pending = VecDeque::from([Pending {
            seq: 1,
            wire: vec![],
            first: now,
            sends: vec![(0, now)],
            retries: 0,
            due: now + INITIAL_RTO,
        }]);
        control.enet.clock = now;
        control
    };
    peer.send(&[0x80, 0, 0x12, 0x34, 0x85, 255, 0, 3, 1, 0, 0, 1, 0, 1, 0, 0])?;
    let mut buf = [0; 1500];
    client.receive(&mut buf, &Counters::default(), &|_| {}, &Extensions::none())?;
    assert!(client.enet.pending.is_empty());
    let size = peer.recv(&mut buf)?;
    assert_eq!(&buf[..size], &[0, 0, 1, 255, 0, 3, 0, 3, 0x12, 0x34]);
    Ok(())
}

#[test]
fn control_handshake_survives_a_late_udp_listener() -> Result<()> {
    let slot = UdpSocket::bind("127.0.0.1:0")?;
    let address = slot.local_addr()?;
    drop(slot);
    let client = UdpSocket::bind("127.0.0.1:0")?;
    client.connect(address)?;
    std::thread::scope(|scope| -> Result<()> {
        let delayed = scope.spawn(move || -> Result<()> {
            std::thread::sleep(Duration::from_millis(120));
            let server = UdpSocket::bind(address)?;
            server.set_read_timeout(Some(Duration::from_secs(2)))?;
            let mut hello = [0; 1500];
            let (length, peer) = server.recv_from(&mut hello)?;
            ensure!(length == 52);
            let mut verify = [0; 48];
            verify[0] = 0x80;
            verify[4..8].copy_from_slice(&[0x83, 255, 0, 1]);
            verify[44..].copy_from_slice(&hello[44..48]);
            server.send_to(&verify, peer)?;
            let (length, _) = server.recv_from(&mut hello)?;
            ensure!(length == 10 && hello[2] == 1);
            let (length, _) = server.recv_from(&mut hello)?;
            ensure!(length > 10 && hello[4] == 0x86);
            Ok(())
        });
        Control::connect(client, 1, &[0x31; 16], None, &|| true)?;
        delayed.join().expect("delayed UDP listener panicked")
    })
}
#[test]
fn missing_ack_retransmits_original_ciphertext_until_acknowledged() -> Result<()> {
    let peer = UdpSocket::bind("127.0.0.1:0")?;
    let sock = UdpSocket::bind("127.0.0.1:0")?;
    peer.connect(sock.local_addr()?)?;
    sock.connect(peer.local_addr()?)?;
    peer.set_read_timeout(Some(Duration::from_secs(1)))?;
    sock.set_read_timeout(Some(Duration::from_secs(1)))?;
    let mut client = {
        let mut control = Control::over(Enet::over(sock), &[0x33; 16]);
        control.crypto_seq = 6;
        control.enet.out_seq = u16::MAX;
        control
    };
    client.queue(&Message::command(0x0302))?;
    let mut original = [0u8; 100];
    let size = peer.recv(&mut original)?;
    assert_eq!(original[6..8], [0, 0]);
    client.enet.pending.front_mut().unwrap().due = Instant::now();
    client.enet.retry()?;
    let mut retry = [0u8; 100];
    assert_eq!(peer.recv(&mut retry)?, size);
    assert_eq!(&retry[4..size], &original[4..size]);
    assert_eq!(client.crypto_seq, 7);
    peer.send(&[0, 0, 1, 0, 0, 0, 0, 0, retry[2], retry[3]])?;
    client.receive(
        &mut retry,
        &Counters::default(),
        &|_| {},
        &Extensions::none(),
    )?;
    assert!(client.enet.pending.is_empty());
    Ok(())
}

#[test]
fn host_termination_is_authenticated() {
    let wire = [
        1, 0, 28, 0, 0, 0, 0, 0, 3, 254, 144, 34, 10, 87, 204, 104, 121, 75, 196, 56, 141, 145,
        236, 121, 29, 209, 17, 63, 231, 150, 241, 191,
    ];
    assert_eq!(
        host_message(&cipher(&[0x64; 16]), &wire).map(|(_, kind, _)| kind),
        Some(0x0109)
    );
    assert!(host_message(&cipher(&[0; 16]), &wire).is_none());
}

#[test]
fn reordered_clipboard_chunks_and_enet_fragments_are_delivered_as_one_text() -> Result<()> {
    let peer = UdpSocket::bind("127.0.0.1:0")?;
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    socket.connect(peer.local_addr()?)?;
    peer.connect(socket.local_addr()?)?;
    socket.set_read_timeout(Some(Duration::from_secs(1)))?;
    let key = cipher(&[0x42; 16]);
    let mut client = Control::over(Enet::over(socket), &[0x42; 16]);
    let text = "x".repeat(ext::CHUNK + 20);
    let messages = Chunker::default().split(text.as_bytes());
    let mut extensions = Extensions::none();
    extensions.mask = ext::CLIPBOARD;
    let results = std::cell::RefCell::new(Vec::new());
    for i in [1usize, 0, 1] {
        let crypto_seq = i as u32 + 1;
        let mut body = ext::CLIPBOARD_TEXT.to_le_bytes().to_vec();
        body.extend((messages[i].len() as u16).to_le_bytes());
        body.extend(&messages[i]);
        let tag = key
            .seal_in_place_separate_tag(nonce(crypto_seq, b"HC"), Aad::empty(), &mut body)
            .unwrap();
        let mut wire = 1u16.to_le_bytes().to_vec();
        wire.extend(((20 + body.len()) as u16).to_le_bytes());
        wire.extend(crypto_seq.to_le_bytes());
        wire.extend(tag.as_ref());
        wire.extend(body);
        let mut send = |datagram: &[u8]| -> Result<()> {
            peer.send(datagram)?;
            client.receive(
                &mut [0; 1500],
                &Counters::default(),
                &|event| {
                    if let Event::Clipboard(text) = event {
                        results.borrow_mut().push(text);
                    }
                },
                &extensions,
            )
        };
        if i == 0 {
            let split = wire.len() / 2;
            for (index, offset, bytes) in [(1u16, split, &wire[split..]), (0, 0, &wire[..split])] {
                let mut data = vec![0x80, 0, 0, 0, 0x88, 0];
                data.extend((1 + index).to_be_bytes());
                data.extend(1u16.to_be_bytes());
                data.extend((bytes.len() as u16).to_be_bytes());
                data.extend(2u32.to_be_bytes());
                data.extend(u32::from(index).to_be_bytes());
                data.extend((wire.len() as u32).to_be_bytes());
                data.extend((offset as u32).to_be_bytes());
                data.extend(bytes);
                send(&data)?;
            }
        } else {
            let mut data = vec![0x80, 0, 0, 0, 0x86, 0];
            data.extend(3u16.to_be_bytes());
            data.extend((wire.len() as u16).to_be_bytes());
            data.extend(wire);
            send(&data)?;
        }
    }
    assert_eq!(results.into_inner(), vec![text]);
    Ok(())
}

fn loopback_client(key: [u8; 16]) -> Result<(Control, UdpSocket)> {
    let peer = UdpSocket::bind("127.0.0.1:0")?;
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    socket.connect(peer.local_addr()?)?;
    peer.connect(socket.local_addr()?)?;
    socket.set_read_timeout(Some(Duration::from_millis(200)))?;
    peer.set_read_timeout(Some(Duration::from_millis(200)))?;
    let client = Control::over(Enet::over(socket), &key);
    Ok((client, peer))
}

/// A host message sealed like the host does, wrapped in one reliable ENet command.
fn reliable_host_message(
    key: [u8; 16],
    crypto_seq: u32,
    enet_seq: u16,
    kind: u16,
    payload: &[u8],
) -> Vec<u8> {
    let key = cipher(&key);
    let mut body = kind.to_le_bytes().to_vec();
    body.extend((payload.len() as u16).to_le_bytes());
    body.extend(payload);
    let tag = key
        .seal_in_place_separate_tag(nonce(crypto_seq, b"HC"), Aad::empty(), &mut body)
        .unwrap();
    let mut wire = 1u16.to_le_bytes().to_vec();
    wire.extend(((20 + body.len()) as u16).to_le_bytes());
    wire.extend(crypto_seq.to_le_bytes());
    wire.extend(tag.as_ref());
    wire.extend(body);
    let mut data = vec![0x86, 0];
    data.extend(enet_seq.to_be_bytes());
    data.extend((wire.len() as u16).to_be_bytes());
    data.extend(wire);
    data
}

fn timed(commands: &[u8]) -> Vec<u8> {
    let mut datagram = vec![0x80, 0, 0, 0];
    datagram.extend(commands);
    datagram
}

#[test]
fn termination_codes_map_like_moonlight() {
    assert_eq!(
        HostTermination::code(&0x8003_0023u32.to_be_bytes()),
        0x8003_0023
    );
    assert_eq!(HostTermination::code(&[0x00, 0x01]), 0x0100);
    assert_eq!(HostTermination::code(&[]), 0x0100);
    assert_eq!(
        HostTermination::from_code(0x8003_0023, true),
        HostTermination::Graceful
    );
    assert_eq!(
        HostTermination::from_code(0x8003_0023, false),
        HostTermination::BeforeFirstFrame
    );
    assert_eq!(
        HostTermination::from_code(0x0100, true),
        HostTermination::Graceful
    );
    assert_eq!(
        HostTermination::from_code(0x800e_9302, true),
        HostTermination::ProtectedContent
    );
    assert_eq!(
        HostTermination::from_code(0x800e_9403, false),
        HostTermination::FrameConversion
    );
    assert_eq!(
        HostTermination::from_code(7, true),
        HostTermination::Other(7)
    );
}

#[test]
fn host_termination_after_frames_is_graceful_and_typed() -> Result<()> {
    let key = [0x51; 16];
    let (mut client, peer) = loopback_client(key)?;
    let metrics = Counters::default();
    metrics.video_complete.store(3, Ordering::Relaxed);
    peer.send(&timed(&reliable_host_message(
        key,
        1,
        1,
        0x0109,
        &0x8003_0023u32.to_be_bytes(),
    )))?;
    let error = client
        .receive(&mut [0; 1500], &metrics, &|_| {}, &Extensions::none())
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<HostTermination>(),
        Some(&HostTermination::Graceful)
    );
    Ok(())
}

#[test]
fn unhandled_enet_commands_are_skipped_and_the_rest_of_the_datagram_still_counts() -> Result<()> {
    let key = [0x52; 16];
    let (mut client, peer) = loopback_client(key)?;
    let now = Instant::now();
    client.enet.out_seq = 1;
    client.enet.pending.push_back(Pending {
        seq: 1,
        wire: vec![],
        first: now,
        sends: vec![(0, now)],
        retries: 0,
        due: now + INITIAL_RTO,
    });
    // SEND_UNRELIABLE with three data bytes, then BANDWIDTH_LIMIT on channel 0, then the ACK
    // for the pending message: before, the first command stopped parsing.
    let mut commands = vec![0x07, 0, 0, 0, 0, 0, 0, 3, 1, 2, 3];
    commands.extend([0x0a, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    commands.extend([0x01, 0, 0, 0, 0, 1, 0, 0]);
    peer.send(&timed(&commands))?;
    client.receive(
        &mut [0; 1500],
        &Counters::default(),
        &|_| {},
        &Extensions::none(),
    )?;
    assert!(client.enet.pending.is_empty());
    Ok(())
}

#[test]
fn an_enet_disconnect_ends_the_session_only_without_authenticated_traffic() -> Result<()> {
    let key = [0x53; 16];
    let (mut client, peer) = loopback_client(key)?;
    let metrics = Counters::default();
    let disconnect = [0x84, 255, 0, 9, 0, 0, 0, 0];
    peer.send(&timed(&disconnect))?;
    client.receive(&mut [0; 1500], &metrics, &|_| {}, &Extensions::none())?;
    let mut ack = [0; 64];
    let size = peer.recv(&mut ack)?;
    assert_eq!(ack[2] & 15, 1, "the DISCONNECT is acknowledged");
    assert!(size >= 10);
    assert!(client.enet.disconnect_hint.is_some());
    // An authenticated message clears the hint: the session is still alive.
    peer.send(&timed(&reliable_host_message(key, 1, 1, 0x0200, &[])))?;
    client.receive(&mut [0; 1500], &metrics, &|_| {}, &Extensions::none())?;
    assert!(client.enet.disconnect_hint.is_none());
    // Without one, the next pass after the grace period ends the session.
    client.enet.disconnect_hint = Some(Instant::now() - DISCONNECT_GRACE);
    assert!(
        client
            .receive(&mut [0; 1500], &metrics, &|_| {}, &Extensions::none())
            .is_err()
    );
    Ok(())
}

#[test]
fn rtt_comes_from_the_echoed_send_even_after_a_retransmission() -> Result<()> {
    let (mut client, peer) = loopback_client([0x61; 16])?;
    let metrics = Counters::default();
    client.queue(&Message::command(0x0302))?;
    let mut first = [0u8; 100];
    peer.recv(&mut first)?;
    std::thread::sleep(Duration::from_millis(30));
    client.enet.pending.front_mut().unwrap().due = Instant::now();
    client.enet.retry()?;
    let mut retry = [0u8; 100];
    peer.recv(&mut retry)?;
    assert_ne!(
        first[2..4],
        retry[2..4],
        "each send carries its own timestamp"
    );
    assert_eq!(client.enet.pending.front().unwrap().retries, 1);
    // The host acknowledges the retransmission: its timestamp is echoed.
    let seq = client.enet.out_seq.to_be_bytes();
    peer.send(&[
        0, 0, 1, 0, seq[0], seq[1], seq[0], seq[1], retry[2], retry[3],
    ])?;
    client.receive(&mut [0; 1500], &metrics, &|_| {}, &Extensions::none())?;
    assert!(client.enet.pending.is_empty());
    let rtt = client.enet.srtt.expect("the retransmission was measured");
    assert!(
        rtt < Duration::from_millis(30),
        "measured from the retry, not the first send"
    );
    assert!(metrics.snapshot().control_rtt_us.is_some());
    Ok(())
}

#[test]
fn the_retransmission_timeout_follows_the_measured_rtt_within_bounds() -> Result<()> {
    let (mut client, _peer) = loopback_client([0x62; 16])?;
    assert_eq!(client.enet.rto(), INITIAL_RTO);
    client.enet.sample_rtt(Duration::from_millis(150));
    // A VPN link with 150 ms RTT no longer retransmits every message after 90 ms.
    assert_eq!(client.enet.rto(), Duration::from_millis(450));
    for _ in 0..50 {
        client.enet.sample_rtt(Duration::from_millis(2));
    }
    assert_eq!(client.enet.rto(), MIN_RTO);
    client.enet.sample_rtt(Duration::from_secs(5));
    assert_eq!(client.enet.rto(), MAX_RTO);
    Ok(())
}

#[test]
fn queued_input_is_sent_at_once_without_waiting_for_a_timeout() -> Result<()> {
    let (client, peer) = loopback_client([0x63; 16])?;
    let inputs = Arc::new(InputQueue::new(8));
    let stop = Arc::new(AtomicBool::new(false));
    let (wake, wakes) = ControlWake::new();
    let control = std::thread::spawn({
        let inputs = inputs.clone();
        let stop = stop.clone();
        move || {
            client.run(
                inputs,
                Arc::default(),
                stop,
                Arc::default(),
                Extensions::none(),
                wake,
                wakes,
                |_| {},
            )
        }
    });
    // Let the loop settle into its wait; the keepalive is due only after 100 ms.
    std::thread::sleep(Duration::from_millis(40));
    let pushed = Instant::now();
    inputs
        .push(Input::Key {
            code: 65,
            down: true,
        })
        .unwrap();
    let mut buf = [0u8; 1500];
    peer.recv(&mut buf)?;
    assert_eq!(buf[4], 0x86, "a reliable message");
    assert!(
        pushed.elapsed() < Duration::from_millis(40),
        "sent on the wakeup, not on a later timer"
    );
    stop.store(true, Ordering::Release);
    control.join().unwrap()?;
    Ok(())
}

#[test]
fn invalidation_requests_carry_moonlights_payload() {
    let message = invalidate_references(7, 9);
    assert_eq!(message.kind, 0x0301);
    assert_eq!(message.payload.len(), 24);
    assert_eq!(message.payload[..8], 7u64.to_le_bytes());
    assert_eq!(message.payload[8..16], 9u64.to_le_bytes());
    assert_eq!(message.payload[16..], [0; 8]);
}

#[test]
fn feedback_checks_lengths_slots_and_replay() {
    let mut seen = Replay::default();
    assert!(seen.accept(64));
    assert!(seen.accept(1));
    assert!(!seen.accept(0));
    assert!(!seen.accept(64));
    assert!(seen.accept(65));
    assert!(feedback(0x5500, &[16, 0, 0, 0, 0, 0]).is_none());
    assert!(feedback(0x5501, &[1, 0, 60, 0]).is_none());
    // Moonlight's adaptive triggers: flags, both types, left and right parameters.
    let mut triggers = [0u8; 25];
    triggers[..5].copy_from_slice(&[3, 0, 0x08, 0x21, 0x26]);
    triggers[5..15].fill(1);
    triggers[15..].fill(2);
    let (left, right) = (
        [0x21, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
        [0x26, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2],
    );
    for (flags, expected) in [
        (0x08, (Some(left), None)),
        (0x04, (None, Some(right))),
        (0x0c, (Some(left), Some(right))),
    ] {
        triggers[2] = flags;
        let Some(Event::GamepadTriggerEffects { slot, left, right }) = feedback(0x5503, &triggers)
        else {
            panic!("no trigger effects for flags {flags:#x}");
        };
        assert_eq!((slot, (left, right)), (3, expected));
    }
    assert!(feedback(0x5503, &triggers[..24]).is_none());
    assert!(matches!(
        feedback(0x5501, &[15, 0, 60, 0, 2]),
        Some(Event::GamepadMotionRequest {
            slot: 15,
            sensor: 2,
            rate_hz: 60,
        })
    ));
}

#[test]
fn a_network_report_carries_the_queue_and_the_decoder_of_its_interval() {
    use std::sync::atomic::Ordering::Relaxed;
    let u16_at = |p: &[u8], at: usize| u16::from_le_bytes([p[at], p[at + 1]]);
    let counters = Arc::new(crate::metrics::Counters::default());
    let mut base = ReportBase::default();
    let silent = network_report(&counters, &mut base, Duration::from_millis(500));
    assert_eq!(silent.payload.len(), 33);
    assert_eq!(silent.payload[24], 0, "no decoder report yet");

    let decoder = crate::DecoderReport(counters.clone());
    counters.video_queue_drops.fetch_add(2, Relaxed);
    for _ in 0..30 {
        decoder.decoded(1);
        decoder.decode_time(Duration::from_millis(4));
    }
    decoder.dropped(1);
    let first = network_report(&counters, &mut base, Duration::from_millis(500)).payload;
    assert_eq!(u16_at(&first, 22), 2);
    assert_eq!(first[24], 3, "counts and times");
    assert_eq!((u16_at(&first, 25), u16_at(&first, 27)), (30, 1));
    assert_eq!(u32::from_le_bytes(first[29..33].try_into().unwrap()), 4_000);

    // The next report counts only its own interval.
    decoder.decoded(1);
    let second = network_report(&counters, &mut base, Duration::from_millis(500)).payload;
    assert_eq!(u16_at(&second, 22), 0);
    assert_eq!(second[24], 1, "counts without times");
    assert_eq!((u16_at(&second, 25), u16_at(&second, 27)), (1, 0));
}
