//! Application state shared by the desktop and Android front ends.
//! A snapshot contains a private key and must only be saved in OS-protected storage.
mod client;
mod errors;
#[cfg(test)]
mod lifecycle_tests;
mod profile;
mod session;
mod state;
#[cfg(test)]
mod tests;

pub use client::{Client, ReportDelivery, discover_hosts};
pub use errors::{terminal_resume_error, user_error};
pub use profile::{Profile, select_video, supports_video};
pub use rustylight_host::{
    App, ClipboardChannel, ClipboardDirection, ClipboardKind, ClipboardOffer, ClipboardStatus,
    HostError,
};
pub use rustylight_stream::{
    AudioLayout, ControlClosed, CursorImage, DecoderReport, Event, HdrMetadata, HostCursor,
    HostDisplay, HostTermination, Input, InputSender, LatencySample, MediaSinks, Pen, Stream,
    StreamMetrics, StreamOptions, TriggerEffect, VideoCodec, battery, extensions,
    raise_current_thread,
};
pub use session::Begin;
pub use state::{HostStatus, Info};
