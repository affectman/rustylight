"""Build the native libraries for the Android Gradle plugin."""
import hashlib
import os
import urllib.request
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys

sdk, output = map(Path, sys.argv[1:3])
root = Path(__file__).resolve().parents[2]
targets = {
    "arm64-v8a": ("aarch64-linux-android", "aarch64-linux-android"),
    "armeabi-v7a": ("armv7-linux-androideabi", "armv7a-linux-androideabi"),
    "x86_64": ("x86_64-linux-android", "x86_64-linux-android"),
}
prebuilts = {"Windows": "windows-x86_64", "Darwin": "darwin-x86_64", "Linux": "linux-x86_64"}
ndk = Path(os.environ.get("ANDROID_NDK_HOME") or sdk / "ndk" / "29.0.14206865")
bin_dir = ndk / "toolchains/llvm/prebuilt" / prebuilts[platform.system()] / "bin"
exe = ".exe" if os.name == "nt" else ""
wrapper = ".cmd" if os.name == "nt" else ""
cargo = shutil.which("cargo") or str(Path.home() / ".cargo/bin" / ("cargo" + exe))
target_dir = root / "clients/android/app/build/rust-target"


# The armeabi-v7a Skia archives published as `skia-binaries-<version>` releases of this
# repository, pinned by file name and SHA-256.
ARMV7_SKIA = {
    "0.157.0": (
        "skia-binaries-30669978c3f39a73e8a7-armv7-linux-androideabi-ganesh-gl-jpegd-jpege-pdf-vulkan.tar.gz",
        "6bddd73006f027d96f7b0de47cb234883b116bc447c8fa9c2da04e9f0b349156",
    ),
}
RELEASES = "https://github.com/affectman/rustylight/releases/download"


def armv7_skia_binaries_url():
    """Points skia-bindings at our armeabi-v7a Skia archive: rust-skia publishes none for it.

    The archive comes from clients/android/skia/build-armv7.sh and is published in the
    `skia-binaries-<version>` release of this repository; it is downloaded over plain HTTPS
    and checked against ARMV7_SKIA. A copy in target/skia-binaries/<version> is used as is.
    """
    lock = (root / "Cargo.lock").read_text()
    version = re.search(r'name = "skia-bindings"\r?\nversion = "([^"]+)"', lock).group(1)
    cache = root / "target/skia-binaries" / version
    if not any(cache.glob("skia-binaries-*-armv7-linux-androideabi-*.tar.gz")):
        if version not in ARMV7_SKIA:
            sys.exit(f"No armeabi-v7a Skia {version} in {cache}, and none is published for it. "
                     "Build it with clients/android/skia/build-armv7.sh, or leave armeabi-v7a out "
                     "with -Prustylight.abis=arm64-v8a,x86_64.")
        name, digest = ARMV7_SKIA[version]
        url = f"{RELEASES}/skia-binaries-{version}/{name}"
        print(f"Downloading {url}", flush=True)
        with urllib.request.urlopen(url, timeout=120) as response:
            data = response.read()
        if hashlib.sha256(data).hexdigest() != digest:
            sys.exit(f"The armeabi-v7a Skia archive from {url} does not match its pinned SHA-256")
        cache.mkdir(parents=True, exist_ok=True)
        partial = cache / (name + ".partial")
        partial.write_bytes(data)
        partial.replace(cache / name)
    # skia-bindings fills in {key}; a missing key makes it fall back to a Skia source build.
    return "file://" + cache.as_posix() + "/skia-binaries-{key}.tar.gz"


for abi in sys.argv[3:]:
    target, compiler_target = targets[abi]
    target_env = target.replace("-", "_")
    compiler = f"{compiler_target}29-clang"
    cc = bin_dir / (compiler + wrapper)
    if not cc.is_file():
        sys.exit(f"Install Android NDK 29.0.14206865 or set ANDROID_NDK_HOME. Missing {cc}")
    env = dict(os.environ)
    env.update({
        "ANDROID_NDK_HOME": str(ndk),
        f"CARGO_TARGET_{target_env.upper()}_LINKER": str(cc),
        f"CC_{target_env}": str(cc),
        f"CXX_{target_env}": str(bin_dir / (compiler + "++" + wrapper)),
        f"AR_{target_env}": str(bin_dir / ("llvm-ar" + exe)),
        "CARGO_TARGET_DIR": str(target_dir),
        # The Slint Android backend compiles its Java helper with javac and d8 from the SDK.
        "ANDROID_HOME": str(sdk),
        "ANDROID_NDK": str(ndk),
        "ANDROID_SDK_ROOT": str(sdk),
    })
    if abi == "armeabi-v7a":
        env["SKIA_BINARIES_URL"] = armv7_skia_binaries_url()
    subprocess.run([cargo, "build", "--locked", "--release", "--target", target, "-p", "rustylight-android"],
                   env=env, cwd=root, check=True)
    library = output / abi / "librustylight_android.so"
    library.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(target_dir / target / "release" / library.name, library)
