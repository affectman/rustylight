//! Deterministic damaged input for robustness tests: a parser of network data must never panic
//! or grow without bound, whatever arrives. A fixed seed makes every failure reproducible.

/// xorshift64: small, fast and the same on every platform.
pub(crate) struct Noise(u64);

impl Noise {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    pub(crate) fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub(crate) fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound.max(1) as u64) as usize
    }

    pub(crate) fn bytes(&mut self, max: usize) -> Vec<u8> {
        let len = self.below(max + 1);
        (0..len).map(|_| self.next() as u8).collect()
    }

    /// `valid` damaged the ways a network damages it: flipped bytes, cut short, extended,
    /// with a stretch repeated or set to the extremes. Sometimes left whole.
    pub(crate) fn mutate(&mut self, valid: &[u8]) -> Vec<u8> {
        let mut out = valid.to_vec();
        for _ in 0..=self.below(4) {
            match self.below(6) {
                0 if !out.is_empty() => {
                    let at = self.below(out.len());
                    out[at] ^= 1 << self.below(8);
                }
                1 if !out.is_empty() => {
                    let at = self.below(out.len());
                    out[at] = self.next() as u8;
                }
                2 => out.truncate(self.below(out.len() + 1)),
                3 => {
                    let extra = self.bytes(64);
                    out.extend(extra);
                }
                4 if !out.is_empty() => {
                    let start = self.below(out.len());
                    let end = start + self.below(out.len() - start + 1);
                    let stretch = out[start..end].to_vec();
                    out.splice(start..start, stretch);
                }
                5 if !out.is_empty() => {
                    let start = self.below(out.len());
                    let end = (start + self.below(8)).min(out.len());
                    let value = if self.below(2) == 0 { 0 } else { 0xff };
                    out[start..end].fill(value);
                }
                _ => {}
            }
        }
        out
    }
}
