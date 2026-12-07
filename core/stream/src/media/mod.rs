//! Rustyshine RTP receivers. Wire headers stay outside the FEC decoder: only
//! the payload suffix is needed to reconstruct the original media bytes.
mod audio;
pub(crate) mod channel;
#[cfg(test)]
mod tests;
mod video;

pub(crate) use audio::AudioReceiver;
pub(crate) use video::{VideoCounters, VideoReceiver};
