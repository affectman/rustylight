fn main() {
    // The stream overlay exists only in the webOS build; other targets build a stub.
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if os == "linux" && arch == "arm" {
        slint_build::compile("ui/overlay.slint").expect("overlay.slint");
        // The IPK carries SDL2-webOS in lib/ next to bin/.
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN/../lib");
    }
}
