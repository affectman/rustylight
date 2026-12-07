use std::{env, path::PathBuf};

fn main() {
    // Skia, the renderer of the Slint launcher, is C++: link the NDK's C++ runtime statically so
    // the APK needs no libc++_shared.so. The archives are named by full path: putting their
    // directory on the search path would make `-lc` pick the static libc.a over the system libc.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("android") {
        return;
    }
    println!("cargo:rerun-if-env-changed=ANDROID_NDK_HOME");
    let ndk = PathBuf::from(
        env::var("ANDROID_NDK_HOME").expect("ANDROID_NDK_HOME must point to the NDK"),
    );
    let triple = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "aarch64-linux-android",
        "x86_64" => "x86_64-linux-android",
        "arm" => "arm-linux-androideabi",
        "x86" => "i686-linux-android",
        other => panic!("unsupported Android architecture {other}"),
    };
    let prebuilt = std::fs::read_dir(ndk.join("toolchains/llvm/prebuilt"))
        .expect("NDK LLVM toolchain")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.is_dir())
        .expect("NDK host toolchain");
    let lib = prebuilt.join("sysroot/usr/lib").join(triple);
    for archive in ["libc++_static.a", "libc++abi.a"] {
        println!(
            "cargo:rustc-cdylib-link-arg={}",
            lib.join(archive).display()
        );
    }
    println!("cargo:rerun-if-changed=native/hash_memory.cpp");
    cc::Build::new()
        .cpp(true)
        .cpp_link_stdlib(None)
        .flag("-std=c++17")
        .file("native/hash_memory.cpp")
        .compile("rustylight_cxx_shim");
}
