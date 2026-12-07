//! The stream profile and which video modes a host and a device share.
use crate::{StreamOptions, VideoCodec};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Profile {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub hevc: bool,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 18000,
            hevc: false,
        }
    }
}

impl Profile {
    pub fn gaming() -> Self {
        Self {
            width: 2560,
            height: 1600,
            fps: 120,
            bitrate_kbps: 62000,
            hevc: true,
        }
    }

    pub(crate) fn validate(self) -> Result<()> {
        ensure!(
            (320..=8192).contains(&self.width)
                && (200..=4320).contains(&self.height)
                && self.width.is_multiple_of(2)
                && self.height.is_multiple_of(2)
                && (1..=360).contains(&self.fps)
                && (500..=500000).contains(&self.bitrate_kbps),
            "Параметры потока вне поддерживаемого диапазона"
        );
        Ok(())
    }
}

pub fn supports_video(host_modes: u32, codec: VideoCodec, options: StreamOptions) -> bool {
    let mode = match (codec, options.hdr, options.chroma_444) {
        (VideoCodec::H264, false, false) => 1,
        (VideoCodec::H264, false, true) => 0x40000,
        (VideoCodec::Hevc, false, false) => 0x100,
        (VideoCodec::Hevc, true, false) => 0x200,
        (VideoCodec::Hevc, false, true) => 0x80000,
        (VideoCodec::Hevc, true, true) => 0x100000,
        (VideoCodec::Av1, false, false) => 0x10000,
        (VideoCodec::Av1, true, false) => 0x20000,
        (VideoCodec::Av1, false, true) => 0x200000,
        (VideoCodec::Av1, true, true) => 0x400000,
        (VideoCodec::H264, true, _) => return false,
    };
    host_modes & mode != 0
}

pub fn select_video(
    host_modes: u32,
    options: StreamOptions,
    candidates: impl IntoIterator<Item = VideoCodec>,
    mut local_supports: impl FnMut(VideoCodec) -> bool,
) -> Option<VideoCodec> {
    candidates
        .into_iter()
        .find(|&codec| supports_video(host_modes, codec, options) && local_supports(codec))
}
