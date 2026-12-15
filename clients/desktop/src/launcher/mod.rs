//! The desktop side of the shared launcher (`rustylight-launcher`): its settings pages, storage
//! and session start, controller navigation and the release check.
pub mod front;
pub mod host;
pub mod navigation;
pub mod reports;
pub mod updates;

/// Set while a stream window runs. The launcher then lets go of the controllers: the player
/// opens them itself, and two processes sending rumble, lights and the handshakes of
/// PlayStation and Switch pads to one device over HIDAPI fight over it.
pub static VIEWER_RUNNING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Marks the stream window as running until dropped.
pub struct ViewerRunning;

impl ViewerRunning {
    pub fn start() -> Self {
        VIEWER_RUNNING.store(true, std::sync::atomic::Ordering::Release);
        Self
    }
}

impl Drop for ViewerRunning {
    fn drop(&mut self) {
        VIEWER_RUNNING.store(false, std::sync::atomic::Ordering::Release);
    }
}
