fn main() {
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    match os.as_str() {
        "windows" => {
            println!("cargo:rerun-if-changed=native/windows.cpp");
            cc::Build::new()
                .cpp(true)
                .file("native/windows.cpp")
                .flag_if_supported("/std:c++17")
                .compile("rustylight_video");
            for lib in [
                "mfplat", "mfuuid", "mf", "ole32", "d3d11", "dxgi", "user32", "uuid", "gdi32",
                "comctl32", "d2d1", "dwrite",
            ] {
                println!("cargo:rustc-link-lib={lib}");
            }
            // Per-monitor DPI awareness for the launcher, the --viewer process and the CLI.
            let manifest = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
                .join("packaging/windows/rustylight.manifest");
            println!("cargo:rerun-if-changed={}", manifest.display());
            if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
                println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
                println!(
                    "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
                    manifest.display()
                );
            }
            // The family mark on a graphite tile, rendered by rustyshine/scripts/render-mark.py.
            println!("cargo:rerun-if-changed=packaging/windows/rustylight.rc");
            println!("cargo:rerun-if-changed=packaging/windows/rustylight.ico");
            embed_resource::compile("packaging/windows/rustylight.rc", embed_resource::NONE)
                .manifest_optional()
                .expect("Failed to embed the Rustylight application icon");
        }
        "macos" => {
            println!("cargo:rerun-if-changed=native/macos.mm");
            println!("cargo:rerun-if-changed=native/av1_config.hpp");
            println!("cargo:rerun-if-changed=native/frame_pacer.hpp");
            println!("cargo:rerun-if-changed=native/video_color.hpp");
            cc::Build::new()
                .cpp(true)
                .file("native/macos.mm")
                .flag("-std=c++17")
                .flag("-fobjc-arc")
                .compile("rustylight_video");
            for framework in [
                "VideoToolbox",
                "CoreVideo",
                "CoreMedia",
                "CoreImage",
                "CoreGraphics",
                "Metal",
                "QuartzCore",
                "AppKit",
                "Foundation",
            ] {
                println!("cargo:rustc-link-lib=framework={framework}");
            }
        }
        "linux" => {
            for file in ["native/linux.cpp", "native/video_color.hpp"] {
                println!("cargo:rerun-if-changed={file}");
            }
            // FFmpeg 6 or later, libva and the EGL and OpenGL ES of the graphics driver: those of
            // the system, or the static FFmpeg of scripts/release/linux.
            let libraries = [
                "libavcodec",
                "libavutil",
                "libva",
                "libva-drm",
                "egl",
                "glesv2",
            ];
            let probe = |library: &str, link: bool| {
                pkg_config::Config::new()
                    .cargo_metadata(link)
                    .probe(library)
                    .unwrap_or_else(|error| panic!("Rustylight for Linux needs {library}: {error}"))
            };
            let mut build = cc::Build::new();
            for library in libraries {
                build.includes(probe(library, false).include_paths);
            }
            build
                .cpp(true)
                .file("native/linux.cpp")
                .flag("-std=c++17")
                .compile("rustylight_video");
            // A static library comes before the libraries it calls.
            for library in libraries {
                probe(library, true);
            }
        }
        _ => {}
    }
}
