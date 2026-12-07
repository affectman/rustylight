//! Shared part of the TV clients (LG webOS, later Samsung Tizen).
//!
//! The platform crate draws (Slint on its own window), decodes (the TV's media pipeline) and
//! reads the remote; this crate decides what the settings are, where they are kept, what a
//! remote key means and how a session goes from the start on the host to its end.
pub mod front;
pub mod remote;
pub mod session;
pub mod settings;
pub mod store;

pub use front::{TvCaps, TvFront};
pub use settings::TvSettings;
pub use store::Store;
