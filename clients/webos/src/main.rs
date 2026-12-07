//! Rustylight for LG webOS TVs.
//!
//! The app is one process with one window: the shared launcher, and the session drawn over
//! the TV's video plane. Everything that needs the TV is in [`webos`]; other targets build a
//! stub so the workspace checks run anywhere.
#[cfg(all(target_os = "linux", target_arch = "arm"))]
mod webos;

#[cfg(all(target_os = "linux", target_arch = "arm"))]
fn main() {
    if let Err(error) = webos::run() {
        log::error!("Rustylight stopped: {error:#}");
        eprintln!("Rustylight stopped: {error:#}");
        std::process::exit(1);
    }
}

#[cfg(not(all(target_os = "linux", target_arch = "arm")))]
fn main() {
    eprintln!(
        "Rustylight for webOS runs on LG TVs; build it with scripts/release/build-webos.ps1."
    );
    std::process::exit(2);
}
