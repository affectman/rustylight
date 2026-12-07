//! What this device decodes and shows, as `rl_probe` reports it. Hardware decoding needs both a
//! decoder that renders on the GPU and the codec profile on that GPU (DXVA on Windows,
//! VideoToolbox on macOS); a decoder without the profile works in software only.
use crate::config::settings::DecoderMode;
use rustylight_app::VideoCodec;

pub const H264: u32 = 1 << 0;
pub const HEVC: u32 = 1 << 1;
pub const HEVC_10: u32 = 1 << 2;
pub const HEVC_444: u32 = 1 << 3;
pub const HEVC_444_10: u32 = 1 << 4;
pub const AV1: u32 = 1 << 5;
pub const AV1_10: u32 = 1 << 6;
pub const AV1_444: u32 = 1 << 7;
pub const AV1_444_10: u32 = 1 << 8;
pub const SOFT_H264: u32 = 1 << 9;
pub const SOFT_HEVC: u32 = 1 << 10;
pub const SOFT_AV1: u32 = 1 << 11;
pub const HDR_DISPLAY: u32 = 1 << 16;
pub const TEARING: u32 = 1 << 17;
/// The probe ran. Without it (a failed probe) nothing is ruled out and opening decides.
pub const PROBED: u32 = 1 << 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    pub flags: u32,
    /// The largest stream H.264, HEVC and AV1 decode in hardware; 0 × 0 when not known.
    pub max: [(u32, u32); 3],
}

impl Default for Caps {
    /// Nothing known: every mode is worth trying.
    fn default() -> Self {
        Self::unknown()
    }
}

fn index(codec: VideoCodec) -> usize {
    match codec {
        VideoCodec::H264 => 0,
        VideoCodec::Hevc => 1,
        VideoCodec::Av1 => 2,
    }
}

/// The capability bits a mode needs: 4:2:0 or 4:4:4, 8 or 10 bits.
fn needed(codec: VideoCodec, hdr: bool, chroma_444: bool) -> u32 {
    match (codec, hdr, chroma_444) {
        (VideoCodec::H264, false, false) => H264,
        (VideoCodec::H264, ..) => 0,
        (VideoCodec::Hevc, false, false) => HEVC,
        (VideoCodec::Hevc, true, false) => HEVC_10,
        (VideoCodec::Hevc, false, true) => HEVC_444,
        (VideoCodec::Hevc, true, true) => HEVC_444_10,
        (VideoCodec::Av1, false, false) => AV1,
        (VideoCodec::Av1, true, false) => AV1_10,
        (VideoCodec::Av1, false, true) => AV1_444,
        (VideoCodec::Av1, true, true) => AV1_444_10,
    }
}

impl Caps {
    /// A device the probe could not examine: no mode is ruled out.
    pub const fn unknown() -> Self {
        Self {
            flags: !PROBED,
            max: [(0, 0); 3],
        }
    }

    pub const fn new(flags: u32) -> Self {
        Self {
            flags: flags | PROBED,
            max: [(0, 0); 3],
        }
    }

    fn has(self, bits: u32) -> bool {
        bits != 0 && self.flags & bits == bits
    }

    fn fits(self, codec: VideoCodec, size: (u32, u32)) -> bool {
        let (width, height) = self.max[index(codec)];
        (width == 0 && height == 0) || (size.0 <= width && size.1 <= height)
    }

    /// Decodes this mode in hardware at this size.
    pub fn decodes(self, codec: VideoCodec, hdr: bool, chroma_444: bool, size: (u32, u32)) -> bool {
        self.has(needed(codec, hdr, chroma_444)) && self.fits(codec, size)
    }

    /// A decoder for the codec is installed, in hardware or software.
    pub fn installed(self, codec: VideoCodec) -> bool {
        let software = match codec {
            VideoCodec::H264 => SOFT_H264,
            VideoCodec::Hevc => SOFT_HEVC,
            VideoCodec::Av1 => SOFT_AV1,
        };
        self.has(needed(codec, false, false)) || self.has(software)
    }

    /// HEVC in hardware, at least 8-bit 4:2:0.
    pub fn hevc(self) -> bool {
        self.has(HEVC)
    }

    /// AV1 in hardware, at least 8-bit 4:2:0.
    pub fn av1(self) -> bool {
        self.has(AV1)
    }

    /// Some codec decodes 10-bit video in hardware: HDR10 is possible with a suitable display.
    pub fn ten_bit(self) -> bool {
        self.flags & (HEVC_10 | AV1_10) != 0
    }

    /// Some codec decodes 4:4:4 in hardware.
    pub fn full_chroma(self) -> bool {
        self.flags & (HEVC_444 | HEVC_444_10 | AV1_444 | AV1_444_10) != 0
    }

    pub fn hdr_display(self) -> bool {
        self.has(HDR_DISPLAY)
    }

    /// What a stream can rely on with this decoder setting. A software decoder has every
    /// installed codec in 4:2:0 at any size; hardware and automatic choose by the GPU, because the
    /// automatic choice should not land on a codec only the CPU decodes.
    pub fn for_decoder(self, mode: DecoderMode) -> Self {
        if mode != DecoderMode::Software || self.flags & PROBED == 0 {
            return self;
        }
        let mut flags = self.flags & (HDR_DISPLAY | TEARING | PROBED);
        if self.installed(VideoCodec::H264) {
            flags |= H264;
        }
        if self.installed(VideoCodec::Hevc) {
            flags |= HEVC | HEVC_10;
        }
        if self.installed(VideoCodec::Av1) {
            flags |= AV1 | AV1_10;
        }
        Self {
            flags,
            max: [(0, 0); 3],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_need_their_own_profile_and_size() {
        let mut caps = Caps::new(H264 | HEVC | HEVC_10 | AV1);
        caps.max = [(4096, 2304), (8192, 4352), (0, 0)];
        assert!(caps.decodes(VideoCodec::Hevc, true, false, (3840, 2160)));
        assert!(!caps.decodes(VideoCodec::Hevc, false, true, (1920, 1080)));
        assert!(!caps.decodes(VideoCodec::Av1, true, false, (1920, 1080)));
        assert!(caps.decodes(VideoCodec::Av1, false, false, (7680, 4320)));
        assert!(caps.decodes(VideoCodec::H264, false, false, (3840, 2160)));
        assert!(!caps.decodes(VideoCodec::H264, false, false, (5120, 2880)));
        assert!(!caps.decodes(VideoCodec::H264, true, false, (1920, 1080)));
        assert!(caps.ten_bit() && !caps.full_chroma());
    }

    #[test]
    fn an_unprobed_device_rules_nothing_out() {
        let caps = Caps::unknown();
        assert!(caps.decodes(VideoCodec::Av1, true, true, (7680, 4320)));
        assert!(caps.hdr_display() && caps.ten_bit() && caps.full_chroma());
        assert_eq!(caps.for_decoder(DecoderMode::Software), caps);
    }

    #[test]
    fn software_decoding_uses_every_installed_decoder_in_4_2_0() {
        let caps = Caps::new(H264 | SOFT_H264 | SOFT_HEVC | HDR_DISPLAY);
        assert!(!caps.decodes(VideoCodec::Hevc, false, false, (1920, 1080)));
        assert!(caps.installed(VideoCodec::Hevc) && !caps.installed(VideoCodec::Av1));
        let software = caps.for_decoder(DecoderMode::Software);
        assert!(software.decodes(VideoCodec::Hevc, true, false, (3840, 2160)));
        assert!(!software.decodes(VideoCodec::Hevc, false, true, (1920, 1080)));
        assert!(!software.decodes(VideoCodec::Av1, false, false, (1920, 1080)));
        assert!(software.hdr_display());
        assert_eq!(caps.for_decoder(DecoderMode::Automatic), caps);
    }
}
