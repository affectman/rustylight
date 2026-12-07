use super::{audio::*, video::*};
use crate::extensions::FrameLog;
use aes::cipher::{BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// Scalar polynomial arithmetic is independent of the decoder's tables.
fn product(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0;
    while b != 0 {
        if b & 1 != 0 {
            p ^= a;
        }
        a = if a & 128 != 0 {
            (a << 1) ^ 0x1d
        } else {
            a << 1
        };
        b >>= 1;
    }
    p
}

fn video(frame: u32, key: bool, bytes: &[u8], groups: usize) -> Vec<Vec<u8>> {
    video_with(frame, key, bytes, groups, 112, 50)
}

/// Packets of one frame as the host sends them: `groups` FEC blocks of `width`-byte shards with
/// `pct` % parity each.
fn video_with(
    frame: u32,
    key: bool,
    bytes: &[u8],
    groups: usize,
    width: usize,
    pct: usize,
) -> Vec<Vec<u8>> {
    let mut payload = vec![1, 0, 0, if key { 2 } else { 1 }, 0, 0, 0, 0];
    payload[4..6].copy_from_slice(&(((bytes.len() + 7) % width + 1) as u16).to_le_bytes());
    payload.extend(bytes);
    let count = payload.len().div_ceil(width);
    payload.resize(count * width, 0);
    let mut packets = Vec::new();
    for block in 0..groups {
        let start = block * count / groups;
        let k = (block + 1) * count / groups - start;
        let parity = (k * pct).div_ceil(100);
        let mut shards: Vec<Vec<_>> = payload[start * width..(start + k) * width]
            .chunks(width)
            .map(<[u8]>::to_vec)
            .collect();
        for row in 0..parity {
            let mut repair = vec![0; width];
            for (column, source) in shards[..k].iter().enumerate() {
                let divisor = ((parity + column) ^ row) as u8;
                let c = (1..=255).find(|&c| product(c, divisor) == 1).unwrap();
                for (out, &input) in repair.iter_mut().zip(source) {
                    *out ^= product(input, c);
                }
            }
            shards.push(repair);
        }
        for (index, shard) in shards.into_iter().enumerate() {
            let mut packet = vec![0; 32];
            packet[0] = 0x90;
            packet[20..24].copy_from_slice(&frame.to_le_bytes());
            packet[27] = ((block << 4) | ((groups - 1) << 6)) as u8;
            let info = ((k << 22) | (index << 12) | (pct << 4)) as u32;
            packet[28..32].copy_from_slice(&info.to_le_bytes());
            packet.extend(shard);
            packets.push(packet);
        }
    }
    packets
}

fn encrypted_video(key: [u8; 16], counter: u64, packet: &[u8]) -> Vec<u8> {
    let mut prefix = vec![0; 32];
    prefix[..8].copy_from_slice(&counter.to_le_bytes());
    prefix[11] = b'V';
    prefix[12..16].copy_from_slice(&packet[20..24]);
    prefix.extend(packet);
    let cipher = LessSafeKey::new(UnboundKey::new(&aead::AES_128_GCM, &key).unwrap());
    let nonce = Nonce::assume_unique_for_key(prefix[..12].try_into().unwrap());
    let tag = cipher
        .seal_in_place_separate_tag(nonce, Aad::empty(), &mut prefix[32..])
        .unwrap();
    prefix[16..32].copy_from_slice(tag.as_ref());
    prefix
}

#[test]
fn multiblock_video_recovers_reordered_encrypted_and_clear_payloads() {
    let bytes: Vec<_> = (0..820).map(|i| (i * 51) as u8).collect();
    for key in [None, Some([19; 16])] {
        let mut receiver = VideoReceiver::new(key);
        let mut out = vec![];
        let packets = video(1, true, &bytes, 2);
        // Four source + two parity shards per block. Lose two source
        // shards from each, including the frame prefix and last shard.
        for i in [11, 7, 5, 1, 8, 4, 10, 2, 1] {
            let mut packet = key
                .map(|k| encrypted_video(k, i as u64, &packets[i]))
                .unwrap_or_else(|| packets[i].clone());
            assert!(!receiver.push(&mut packet, &mut out));
        }
        assert_eq!(out.as_slice(), std::slice::from_ref(&bytes));
    }
}

#[test]
fn counts_lost_packets_fec_repairs_and_logs_completed_frames() {
    let log = Arc::new(Mutex::new(FrameLog::default()));
    let mut receiver = VideoReceiver::new(None).with_frame_log(log.clone());
    let mut out = vec![];
    let mut packets = video(1, true, &[7; 300], 1);
    assert_eq!(packets.len(), 5, "three data and two parity packets");
    for (sequence, packet) in packets.iter_mut().enumerate() {
        packet[2..4].copy_from_slice(&(sequence as u16 + 60_000).to_be_bytes());
    }
    for index in [0, 2, 3, 4] {
        receiver.push(&mut packets[index].clone(), &mut out);
    }
    assert_eq!(out, [vec![7; 300]]);
    let counters = receiver.counters();
    assert_eq!(
        (
            counters.packets_expected,
            counters.packets_received,
            counters.fec_repaired
        ),
        (5, 4, 1),
        "one data packet lost and repaired by parity"
    );
    assert_eq!(counters.assembled, 1);
    assert!(counters.fec_time > Duration::ZERO, "the repair is timed");
    assert!(log.lock().unwrap().0.iter().any(|(frame, _)| *frame == 1));
}

#[test]
fn video_recycles_shards_without_reusing_previous_frame_bytes() {
    let mut receiver = VideoReceiver::new(None);
    let mut out = Vec::new();
    for (frame, payload) in [(1, vec![4; 300]), (2, vec![5; 247])] {
        for mut packet in video(frame, frame == 1, &payload, 1) {
            assert!(!receiver.push(&mut packet, &mut out));
        }
        assert_eq!(out.pop(), Some(payload));
        assert_eq!(receiver.pool.len(), 3);
    }
}

#[test]
fn video_packet_counts_exclude_duplicates_and_track_reordering_at_wrap() {
    let mut receiver = VideoReceiver::new(None);
    for sequence in [u16::MAX, 1, 1, u16::MAX, u16::MAX - 1] {
        receiver.count_packet(sequence);
    }
    let counters = receiver.counters();
    assert_eq!(
        (counters.packets_expected, counters.packets_received),
        (3, 2)
    );

    for sequence in [0, 0, 200, 199, 1] {
        receiver.count_packet(sequence);
    }
    let counters = receiver.counters();
    assert_eq!(
        (counters.packets_expected, counters.packets_received),
        (202, 5)
    );
}

#[test]
fn lost_reference_requests_key_and_suppresses_dependent_frames() {
    let mut receiver = VideoReceiver::new(None);
    let mut out = vec![];
    assert!(!receiver.push(&mut video(1, true, b"IDR1", 1)[0], &mut out));
    // Frame 2 was lost in its entirety.
    assert!(!receiver.push(&mut video(3, false, b"delta", 1)[0], &mut out));
    let now = Instant::now() + VIDEO_REORDER_TIME;
    assert!(receiver.drain(now, &mut out));
    assert!(!receiver.drain(now, &mut out));
    assert!(receiver.drain(now + IDR_RETRY, &mut out));
    assert!(!receiver.push(&mut video(4, true, b"IDR4", 1)[0], &mut out));
    assert!(!receiver.push(&mut video(5, false, b"pred", 1)[0], &mut out));
    assert_eq!(out, [b"IDR1", b"IDR4", b"pred"]);
}

/// A packet of a frame of the given type (1 P, 2 IDR, 5 recovery after invalidation).
fn typed(frame: u32, kind: u8, bytes: &[u8]) -> Vec<u8> {
    let mut packet = video(frame, false, bytes, 1).remove(0);
    packet[32 + 3] = kind;
    packet
}

#[test]
fn reference_invalidation_reports_the_lost_range_and_resumes_at_the_recovery_frame() {
    let mut receiver = VideoReceiver::new(None).with_rfi(true);
    let mut out = vec![];
    assert!(!receiver.push(&mut video(1, true, b"IDR1", 1)[0], &mut out));
    // Frame 2 is lost; frame 3 depends on it and is dropped too.
    let arrived = Instant::now();
    receiver.push(&mut typed(3, 1, b"P3"), &mut out);
    assert!(
        !receiver.drain(
            arrived + VIDEO_REORDER_TIME + Duration::from_millis(1),
            &mut out
        ),
        "no keyframe is requested"
    );
    assert_eq!(receiver.take_invalidation(), Some((2, 3)));
    assert_eq!(receiver.take_invalidation(), None);
    receiver.push(&mut typed(4, 1, b"P4"), &mut out);
    assert_eq!(receiver.take_invalidation(), Some((2, 4)));
    // The host's recovery frame ends the wait.
    receiver.push(&mut typed(5, 5, b"R5"), &mut out);
    receiver.push(&mut typed(6, 1, b"P6"), &mut out);
    assert_eq!(out, [b"IDR1".to_vec(), b"R5".to_vec(), b"P6".to_vec()]);
}

#[test]
fn an_invalidation_without_recovery_falls_back_to_a_keyframe() {
    let mut receiver = VideoReceiver::new(None).with_rfi(true);
    let mut out = vec![];
    receiver.push(&mut video(1, true, b"IDR1", 1)[0], &mut out);
    let arrived = Instant::now();
    receiver.push(&mut typed(3, 1, b"P3"), &mut out);
    receiver.drain(
        arrived + VIDEO_REORDER_TIME + Duration::from_millis(1),
        &mut out,
    );
    assert!(receiver.take_invalidation().is_some());
    assert!(receiver.drain(arrived + RFI_TIMEOUT + Duration::from_millis(10), &mut out));
    // Now only an IDR passes, not a recovery frame.
    receiver.push(&mut typed(4, 5, b"R4"), &mut out);
    receiver.push(&mut video(5, true, b"IDR5", 1)[0], &mut out);
    assert_eq!(out, [b"IDR1".to_vec(), b"IDR5".to_vec()]);
}

#[test]
fn a_lost_frame_is_declared_within_a_frame_interval_at_120_fps() {
    let mut receiver = VideoReceiver::new(None);
    let mut out = vec![];
    assert!(!receiver.push(&mut video(1, true, b"IDR1", 1)[0], &mut out));
    // Frame 2 never arrives; frame 3 does.
    let arrived = Instant::now();
    assert!(!receiver.push(&mut video(3, false, b"delta", 1)[0], &mut out));
    // Not before the reordering allowance...
    assert!(!receiver.drain(arrived + Duration::from_millis(1), &mut out));
    // ...but well within one 8.3 ms frame interval, not 32 ms later.
    assert!(receiver.drain(arrived + Duration::from_millis(5), &mut out));
    assert_eq!(out, [b"IDR1"]);
}

#[test]
fn video_reordering_across_frames_preserves_decode_order() {
    let mut receiver = VideoReceiver::new(None);
    let mut out = vec![];
    assert!(!receiver.push(&mut video(2, false, b"P", 1)[0], &mut out));
    assert!(out.is_empty());
    assert!(!receiver.push(&mut video(1, true, b"I", 1)[0], &mut out));
    assert_eq!(out, [b"I", b"P"]);
}

#[test]
fn corrupt_video_envelope_and_oversized_datagram_are_dropped() {
    let key = [49; 16];
    let mut packet = encrypted_video(key, 1, &video(1, true, b"OK", 1)[0]);
    let mut receiver = VideoReceiver::new(Some(key));
    let mut out = vec![];
    packet[16] ^= 1;
    receiver.push(&mut packet, &mut out);
    receiver.push(&mut [0; 1700], &mut out);
    assert!(receiver.frames.is_empty() && out.is_empty());
}

/// Damaged, reordered and random datagrams never panic a receiver, and what comes out stays
/// within the sizes a stream can produce.
#[test]
fn receivers_survive_damaged_and_random_datagrams() {
    use crate::noise::Noise;
    let mut noise = Noise::new(0x5eed_0001);
    let key = [49; 16];
    let clear: Vec<Vec<u8>> = (1..=4)
        .flat_map(|frame| video(frame, frame == 1, &[frame as u8; 3000], 2))
        .collect();
    let encrypted: Vec<Vec<u8>> = clear
        .iter()
        .enumerate()
        .map(|(index, packet)| encrypted_video(key, index as u64 + 1, packet))
        .collect();
    let audio = audio_packets(65_530, key, 7);
    let mut out = Vec::new();
    for batch in 0..50 {
        // Fresh receivers now and then, so damage meets every state.
        let mut plain = VideoReceiver::new(None).with_rfi(batch % 2 == 0);
        let mut sealed = VideoReceiver::new(Some(key));
        let mut sound = AudioReceiver::new(Some((key, 7)));
        for _ in 0..200 {
            let pick = noise.below(4);
            let mut packet = match pick {
                0 => {
                    let at = noise.below(clear.len());
                    noise.mutate(&clear[at])
                }
                1 => {
                    let at = noise.below(encrypted.len());
                    noise.mutate(&encrypted[at])
                }
                2 => {
                    let at = noise.below(audio.len());
                    noise.mutate(&audio[at])
                }
                _ => noise.bytes(1600),
            };
            match pick {
                0 => {
                    plain.push(&mut packet, &mut out);
                    plain.poll(&mut out);
                }
                1 => {
                    sealed.push(&mut packet, &mut out);
                    sealed.poll(&mut out);
                }
                2 => {
                    sound.push(&packet, &mut out);
                    sound.poll(&mut out);
                }
                _ => {
                    plain.push(&mut packet.clone(), &mut out);
                    sealed.push(&mut packet.clone(), &mut out);
                    sound.push(&packet, &mut out);
                }
            }
            assert!(out.iter().all(|unit| unit.len() <= 16 * 1024 * 1024));
            out.clear();
            let _ = plain.take_invalidation();
        }
    }
}

fn audio_packets(base: u16, key: [u8; 16], id: u32) -> Vec<Vec<u8>> {
    let mut data: Vec<Vec<u8>> = Vec::new();
    for i in 0..4u8 {
        let seq = base.wrapping_add(i as u16);
        let mut packet = vec![0x80, 97];
        packet.extend(seq.to_be_bytes());
        packet.resize(12, 0);
        let mut iv = [0; 16];
        iv[..4].copy_from_slice(&id.wrapping_add(seq as u32).to_be_bytes());
        let mut shard = [i; 16];
        let cipher = cbc::Encryptor::<aes::Aes128>::new(&key.into(), &iv.into());
        packet.extend(cipher.encrypt_padded_mut::<Pkcs7>(&mut shard, 1).unwrap());
        data.push(packet);
    }
    for (row, coefs) in [[0x77, 0x40, 0x38, 0x0e], [0xc7, 0xa7, 0x0d, 0x6c]]
        .iter()
        .enumerate()
    {
        let mut packet = vec![0; 40];
        packet[..2].copy_from_slice(&[0x80, 127]);
        packet[12] = row as u8;
        packet[13] = 97;
        packet[14..16].copy_from_slice(&base.to_be_bytes());
        for (p, c) in data[..4].iter().zip(coefs) {
            for (out, v) in packet[24..].iter_mut().zip(&p[12..]) {
                *out ^= product(*c, *v);
            }
        }
        data.push(packet);
    }
    data
}

#[test]
fn audio_recovers_ciphertext_before_decryption_across_rtp_wrap() {
    let key = [11; 16];
    let id = 0xffffeeff;
    let mut receiver = AudioReceiver::new(Some((key, id)));
    let mut out = vec![];
    for base in [65532, 0] {
        let packets = audio_packets(base, key, id);
        for i in [5, 1, 4, 3, 3] {
            receiver.push(&packets[i], &mut out);
        }
    }
    assert_eq!(out, [0, 1, 2, 3, 0, 1, 2, 3].map(|v| vec![v]));
}

#[test]
fn audio_waits_for_real_gap_before_skipping() {
    let key = [12; 16];
    let packets = audio_packets(0, key, 9);
    let mut receiver = AudioReceiver::new(Some((key, 9)));
    let mut out = vec![];
    receiver.push(&packets[0], &mut out);
    receiver.drain(Instant::now() + Duration::from_secs(1), &mut out);
    assert_eq!(receiver.next, Some(1));
    receiver.push(&packets[2], &mut out);
    receiver.push(&packets[3], &mut out);
    receiver.drain(Instant::now() + REORDER_TIME, &mut out);
    // The lost packet 1 becomes an empty packet the decoder conceals.
    assert_eq!(out, [vec![0], vec![], vec![2], vec![3]]);
}

/// The receive path of one frame as the stream thread runs it: decryption, sequence counting,
/// reassembly, FEC repair and the copy into the access unit. Frames of 52, 400 and 800 KB in
/// 1200-byte shards with 20 % parity, like a LAN stream from Rustyshine, without loss and with
/// three data shards lost in every FEC block. Prints p50 and p95 per frame.
///
/// `cargo test --release -p rustylight-stream receive_throughput -- --ignored --nocapture`
#[test]
#[ignore = "benchmark"]
fn receive_throughput() {
    const WIDTH: usize = 1200;
    const PCT: usize = 20;
    for (label, size, frames) in [
        ("52 KB", 52_000usize, 400usize),
        ("400 KB", 400_000, 120),
        ("800 KB", 800_000, 80),
    ] {
        let bytes: Vec<u8> = (0..size).map(|i| (i * 131 + i / 7) as u8).collect();
        let shards = (size + 8).div_ceil(WIDTH);
        // Rustyshine keeps a block within 255 packets and a frame within four blocks.
        let groups = shards.div_ceil(255 * 100 / (100 + PCT)).clamp(1, 4);
        let template = video_with(1, true, &bytes, groups, WIDTH, PCT);
        // Three data shards of every block: the first, one in the middle and the last.
        let mut lost = Vec::new();
        let mut index = 0;
        for block in 0..groups {
            let start = block * shards / groups;
            let k = (block + 1) * shards / groups - start;
            let parity = (k * PCT).div_ceil(100);
            lost.extend([index, index + k / 2, index + k - 1]);
            index += k + parity;
        }
        for encrypted in [false, true] {
            for lossy in [false, true] {
                let key = encrypted.then_some([23; 16]);
                let mut receiver = VideoReceiver::new(key);
                let mut out = Vec::new();
                let mut times = Vec::with_capacity(frames);
                let mut sequence = 0u16;
                for frame in 1..=frames as u32 {
                    let mut packets: Vec<Vec<u8>> = template
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| !(lossy && lost.contains(i)))
                        .map(|(i, packet)| {
                            let mut packet = packet.clone();
                            packet[20..24].copy_from_slice(&frame.to_le_bytes());
                            let skipped = if lossy {
                                lost.iter().filter(|&&l| l < i).count()
                            } else {
                                0
                            };
                            let number = sequence.wrapping_add((i - skipped) as u16);
                            packet[2..4].copy_from_slice(&number.to_be_bytes());
                            match key {
                                Some(key) => encrypted_video(key, u64::from(number), &packet),
                                None => packet,
                            }
                        })
                        .collect();
                    sequence = sequence.wrapping_add(template.len() as u16);
                    let started = Instant::now();
                    for packet in &mut packets {
                        receiver.push(packet, &mut out);
                    }
                    times.push(started.elapsed());
                    assert_eq!(out.len(), 1, "{label}: frame {frame} was not delivered");
                    assert_eq!(out.pop().unwrap().len(), size);
                }
                // The first frames fill the shard pool and the caches.
                let mut warm = times.split_off(frames / 10);
                warm.sort();
                let at = |q: f64| warm[((warm.len() - 1) as f64 * q) as usize];
                println!(
                    "receive {label:>6} {:>9} {:>7}: p50 {:>6.1} µs, p95 {:>6.1} µs, {} packets",
                    if encrypted { "encrypted" } else { "clear" },
                    if lossy { "3 lost" } else { "no loss" },
                    at(0.5).as_secs_f64() * 1e6,
                    at(0.95).as_secs_f64() * 1e6,
                    template.len() - if lossy { lost.len() } else { 0 },
                );
            }
        }
    }
}
