//! The audio receiver: RTP packets in order, with lost ones rebuilt from the FEC shards.
use super::video::Block;
use crate::fec::Code;
use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const AUDIO_WINDOW: u16 = 16;

/// How long a gap in audio may wait for a reordered packet.
pub(super) const REORDER_TIME: Duration = Duration::from_millis(32);

/// Opus packet loss concealment covers short gaps; beyond about 20 ms it sounds worse than
/// silence.
const MAX_CONCEALED: u8 = 4;

struct AudioGroup {
    block: Block,
    width: usize,
}

pub(crate) struct AudioReceiver {
    encryption: Option<([u8; 16], u32)>,
    groups: HashMap<u16, AudioGroup>,
    pub(super) next: Option<u16>,
    gap_since: Option<Instant>,
    /// Packets concealed in a row; a longer gap stays silent instead of smeared.
    concealed: u8,
}

impl AudioReceiver {
    pub(crate) fn new(encryption: Option<([u8; 16], u32)>) -> Self {
        Self {
            encryption,
            groups: HashMap::new(),
            next: None,
            gap_since: None,
            concealed: 0,
        }
    }

    pub(crate) fn push(&mut self, packet: &[u8], out: &mut Vec<Vec<u8>>) {
        if !(13..=1560).contains(&packet.len()) || packet[0] != 0x80 {
            return;
        }
        let seq = u16::from_be_bytes([packet[2], packet[3]]);
        let (base, index, payload) = match packet[1] & 0x7f {
            97 => (seq & !3, (seq % 4) as usize, &packet[12..]),
            127 if packet.len() > 24 && packet[12] < 2 && packet[13] == 97 => {
                let base = u16::from_be_bytes([packet[14], packet[15]]);
                if !base.is_multiple_of(4) {
                    return;
                }
                (base, 4 + packet[12] as usize, &packet[24..])
            }
            _ => return,
        };
        let next = *self.next.get_or_insert(base);
        let ahead = base.wrapping_sub(next & !3);
        if ahead > i16::MAX as u16 {
            return;
        }
        if ahead >= AUDIO_WINDOW {
            self.next = Some(base.wrapping_sub(AUDIO_WINDOW - 4));
            self.groups
                .retain(|&old_base, _| base.wrapping_sub(old_base) < AUDIO_WINDOW);
            self.gap_since = None;
        }
        let now = Instant::now();
        let group = self.groups.entry(base).or_insert_with(|| AudioGroup {
            width: payload.len(),
            block: Block::new(4, 2),
        });
        if payload.len() == group.width {
            group.block.insert(index, payload, Code::Audio, None);
        }
        self.drain(now, out);
    }

    pub(crate) fn poll(&mut self, out: &mut Vec<Vec<u8>>) {
        self.drain(Instant::now(), out)
    }

    pub(super) fn drain(&mut self, now: Instant, out: &mut Vec<Vec<u8>>) {
        let Some(mut next) = self.next else { return };
        while !self.groups.is_empty() {
            let base = next & !3;
            let bytes = self
                .groups
                .get(&base)
                .and_then(|g| g.block.shards[(next % 4) as usize].as_deref());
            if let Some(bytes) = bytes {
                if let Some(opus) = self.decrypt(next, bytes) {
                    out.push(opus);
                }
                self.gap_since = None;
                self.concealed = 0;
            } else {
                let later = self.groups.iter().any(|(&id, g)| {
                    id != base
                        || g.block.shards[(next % 4) as usize + 1..]
                            .iter()
                            .any(Option::is_some)
                });
                if !later {
                    self.gap_since = None;
                    break;
                }
                if now.saturating_duration_since(*self.gap_since.get_or_insert(now)) < REORDER_TIME
                {
                    break;
                }
                // The packet is lost: an empty packet asks the decoder to conceal it.
                if self.concealed < MAX_CONCEALED {
                    self.concealed += 1;
                    out.push(Vec::new());
                }
            }
            if next % 4 == 3 {
                self.groups.remove(&base);
            }
            next = next.wrapping_add(1);
        }
        self.next = Some(next);
    }

    fn decrypt(&self, seq: u16, bytes: &[u8]) -> Option<Vec<u8>> {
        let mut data = bytes.to_vec();
        if let Some((key, id)) = self.encryption {
            let mut iv = [0; 16];
            iv[..4].copy_from_slice(&id.wrapping_add(seq as u32).to_be_bytes());
            let clear = cbc::Decryptor::<aes::Aes128>::new(&key.into(), &iv.into())
                .decrypt_padded_mut::<Pkcs7>(&mut data)
                .ok()?;
            let length = clear.len();
            data.truncate(length);
        }
        (!data.is_empty()).then_some(data)
    }
}
