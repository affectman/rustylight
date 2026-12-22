//! A single Rustyshine streaming session. The caller owns launch and resume keys.
mod control;
pub mod extensions;
#[cfg(feature = "fault-injection")]
pub mod fault;
mod fec;
mod hdr;
mod input;
mod input_queue;
mod mailbox;
mod media;
mod metrics;
#[cfg(test)]
mod noise;
mod rtsp;
mod scheduling;
mod session;
mod transport;
mod types;

pub use extensions::{CursorImage, HostCursor, HostDisplay, LatencySample};
pub use hdr::{HdrMetadata, HdrMode};
pub use metrics::{DecoderReport, StreamMetrics};
pub use scheduling::raise_current_thread;
pub use session::{InputSender, MediaSinks, Stream};
pub use types::{
    AudioLayout, Config, ControlClosed, Event, HostTermination, Input, Pen, StreamOptions,
    TriggerEffect, VideoCodec, battery, is_tailscale,
};
