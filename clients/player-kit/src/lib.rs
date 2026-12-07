//! Stream player parts shared by the SDL clients: what SDL reports from the keyboard, the
//! mouse and the controllers becomes what the host receives.
pub mod gamepad;
pub mod keyboard;

pub use gamepad::{PadOptions, Pads};
pub use keyboard::Scaling;
