# Rustylight

**English** · [Русский](docs/readme/README.ru.md) · [简体中文](docs/readme/README.zh-CN.md) · [日本語](docs/readme/README.ja.md) · [Español](docs/readme/README.es.md) · [Deutsch](docs/readme/README.de.md)

Rustylight is a GameStream client for remote desktop and games. It connects to [Rustyshine](https://github.com/affectman/rustyshine) and to Sunshine, on Windows, macOS, Linux, Android, Android TV and LG TVs. The network protocol, pairing and the session are written in Rust; one Slint launcher serves every platform.

![Rustylight: the home screen with the last game and the apps of two computers](docs/images/hero.png)

Rustyshine's base profiles are H.264 1920×1080 at 60 FPS and HEVC 2560×1600 at 120 FPS, both SDR with stereo sound. Other modes depend on the host, the decoder, the display and the audio output.

## Download

Take the file for your device from [Releases](https://github.com/affectman/rustylight/releases):

| Device | File |
|---|---|
| Windows 11 x64 | `Rustylight-windows-x64.msi`, or `Rustylight-windows-x64-portable.zip` without installation |
| macOS 13+ on Apple Silicon | `Rustylight-macos-arm64.dmg` |
| Linux x64: SteamOS 3, Ubuntu 22.04+, Debian 12+, Fedora, Arch | `Rustylight-linux-x64.AppImage` — see [Linux and Steam Deck](#linux-and-steam-deck) |
| Android and Android TV 10+ | `Rustylight-android-arm64-v8a.apk` for most phones; many TVs have a 32-bit system and take `armeabi-v7a` (see [Android TV](#android-tv)); `x86_64` is for emulators |
| LG TVs with webOS 22+ | `Rustylight-lg-webos-arm.ipk`, installed in developer mode — see [LG TVs](#lg-tvs) |

## First connection

1. Start Rustylight. Computers on the local network appear in rows on the home screen. Over a VPN choose **Add computer → Enter address**, for example `192.168.1.50:47989`.
2. On the computer's tile click **Connect**: Rustylight shows a PIN at once. In the Rustyshine panel the request opens on **Home**: enter the four digits and click **Confirm PIN**. In Sunshine use the **PIN** tab. After that the computer's row shows its apps.
3. Pick the desktop or a game. Quality is set on the **Stream profiles** page: **Work** (1080p60), **Game 120**, **Economy** or your own values. The last session is always the first button on the home screen.
4. **Alt+Enter** toggles full screen on Windows, macOS and Linux; on macOS **Ctrl+Cmd+F** works too. For a separate Space on the Mac, like the window's green button gives, choose **Settings → Display → Stream window → macOS full screen**. **Ctrl+Alt+Shift+Q** closes the stream and releases input. **End the game on the host** stops the app on the remote computer. On Android the screen works as a touchpad, with the system keyboard and physical controllers.

The interface follows the system language: Russian, English, German, Spanish, Japanese or Chinese (simplified), and English on any other system. You can change it in **Settings**. The languages other than Russian and English are machine translations.

The client remembers the host's certificate. If you reinstalled Rustyshine and see a message about a changed certificate, check the computer first, then remove the old pairing and get a new PIN. After a short drop Rustylight tries to resume the session for 60 seconds; after that, start the app again from the catalog.

A checked computer address is saved right after you add it, even if pairing is not finished. Automatic discovery uses mDNS on the local network; if a VPN does not carry multicast, add the address by hand.

On Android a pen sends hover, touch, pressure, tilt and the eraser to hosts with native input. For wired Xbox 360, One and Series controllers turn on **Settings → Direct Xbox control over USB**: Android asks for permission when the session starts, and the system driver gets the device back when you leave.

On Windows and macOS a DualSense keeps its adaptive triggers: when the host shows games a virtual DualSense, as Rustyshine does, the triggers resist as the game asks.

The full guide is on the Rustyshine site: [Rustylight](https://affectman.github.io/rustyshine/en/guides/rustylight/) and [the Mac client](https://affectman.github.io/rustyshine/en/guides/mac-client/).

No sound on the TV, the wrong APK, a black screen: see [Questions and answers](https://affectman.github.io/rustyshine/en/start/faq/).

## With a Rustyshine host

Extra features are chosen in **Settings → Rustyshine features** and allowed by the host in its panel. With Sunshine the stream stays standard.

- **Adaptive bitrate.** Twice a second the client reports packet loss, RTT and jitter to the host. The host's current bitrate is in the metrics.
- **Shared clipboard.** Copied text goes both ways; on Windows and macOS images up to 32 MiB go as PNG too. **Ctrl+Shift+Alt+V** still types the clipboard as text, for Sunshine.
- **File transfer.** **Ctrl+Shift+Alt+B** on Windows, **Ctrl+Shift+Option+B** on macOS. Offer a file up to 256 MiB or pick an incoming one; the receiver confirms each transfer and chooses where to save it.
- **Latency measurement.** The metrics show `Input → frame`: from a key or mouse press to the first changed frame being assembled. `submit` adds the queue and decoding.
- **Session handoff.** If a game runs on another device, the tile offers **Continue here**; the game on the host is not restarted.
- **Host display.** **Ctrl+Shift+Alt+N** switches capture to the host's next display; on Android it is in the session menu.
- **Microphone.** **Ctrl+Shift+Alt+U** turns sending the microphone on and off when it is allowed in the settings.
- **QR code when pairing.** If the host's remote panel is on, a QR code with a link to it appears next to the PIN.

## Shortcuts and metrics

In the stream window **Ctrl+Shift+Option+H** on the Mac or **Ctrl+Shift+Alt+H** on Windows and Linux lists all stream shortcuts. **Ctrl+Shift+Option+S** or **Ctrl+Shift+Alt+S** shows and hides the metrics: receive, submit and presented FPS, compressed bitrate, queue wait, frame assembly with FEC, receive thread load, drops, the audio buffer and reconnects. `N/A` means the platform does not confirm actual presentation.

**Ctrl+Shift+Option+O** or **Ctrl+Shift+Alt+O**, or **Select** and **Start** held together for a second on a controller, open the stream menu: resume, metrics, fullscreen, the next host display, the microphone, file transfer, Alt+Tab and the Win key on the computer, disconnect, end the game (it asks first) and close Rustylight. The arrows or the D-pad move through it, Enter or **A** chooses, Escape or **B** goes back. While it is open, nothing reaches the computer.

If the connection is poor for two seconds out of three (more than 3% video packet loss or RTT above 150 ms), a warning with loss and latency appears over the stream.

**Settings → Display** has picture scaling (fit, stretch, fill and crop), custom resolutions (ultrawide, native Mac resolutions, 5K) and custom frame rates (24–240 Hz). If the decoder cannot do a mode, the client drops HDR10, 4:4:4 or the codec in advance and says what changed.

On the home screen typing searches apps by name, Backspace shortens the query and Esc clears it. The tile menu opens with the Menu key, F10, the right mouse button or a gamepad.

## Session reports

Turn on **Settings → Diagnostics → Save session metrics to a file** and start a session. **Open reports folder** shows the files; on the Mac it is `~/Library/Application Support/Rustylight/logs`, on Linux `~/.local/share/Rustylight/logs`. Each session writes its own `rustylight-*.jsonl` with the parameters, per-second measurements, events and a summary. Keys, certificates, the host address and your input are never written. On Android and Android TV **Send session reports** hands every finished report to the computer its session ran on; Rustyshine keeps it next to its logs, and its diagnostics archive carries it under `client-reports/`. Sent reports are removed from the device, and at most the 20 newest are kept until then. A computer that does not take reports (Sunshine, an older Rustyshine) leaves them on the device, and the newest is saved as a file instead: through the system file picker, or into Downloads on a TV without one.

How to compare a session with Moonlight on the same device: [docs/measurement.md](docs/measurement.md).

## Linux and Steam Deck

The client for Linux is new and has less than the others: H.264, HEVC and AV1 in SDR, without HDR10, 4:4:4 and file transfer; the shared clipboard carries text. It is one file for every distribution. Make it executable and start it:

```sh
chmod +x Rustylight-linux-x64.AppImage
./Rustylight-linux-x64.AppImage
```

Video is decoded on the GPU through VA-API, and on the CPU when the system has no driver for it. SteamOS and Arch have one. Elsewhere it is a package:

| System | AMD | Intel | NVIDIA |
|---|---|---|---|
| Ubuntu, Debian | `mesa-va-drivers` | `intel-media-va-driver` | `nvidia-vaapi-driver` |
| Fedora | `mesa-va-drivers-freeworld`, from [RPM Fusion](https://rpmfusion.org/) | `intel-media-driver`, from [RPM Fusion](https://rpmfusion.org/) | `libva-nvidia-driver` |

On a Steam Deck do this in desktop mode, then choose **Add to Steam** in the file's menu: Rustylight starts from the gaming mode like a game.

## Android TV

1. **Pick the build.** Many televisions run a 32-bit Android even on a 64-bit processor and take `Rustylight-android-armeabi-v7a.apk`. The `arm64-v8a` build installs only on a 64-bit system; elsewhere Android says **App not installed**. With adb, `adb shell getprop ro.product.cpu.abilist` names the system: `arm64-v8a` first means 64-bit.
2. **Put the file on the TV.** The free **Downloader** app from Google Play on the TV opens `https://github.com/affectman/rustylight/releases/latest/download/Rustylight-android-armeabi-v7a.apk` (or the same address ending in `arm64-v8a.apk`). A USB stick with a file manager, or `adb install`, works too.
3. When Android asks, allow that app to install unknown apps, then open Rustylight. Later versions come from **Settings → Update the app**.

## LG TVs

The LG client is a native webOS app. It is not in the LG Content Store: the store takes only web apps from ordinary sellers, and the TV browser cannot open the UDP sockets a low-latency stream needs. Install it in developer mode:

1. On the TV install **Developer Mode** from the LG Content Store, sign in with an LG developer account (free at webostv.developer.lge.com) and turn on **Dev Mode Status** and **Key Server**. The app shows the TV's IP and a passphrase.
2. Build the IPK with `pwsh -File scripts/release/build-webos.ps1`, or take it from a release. A build lands in `target/webos`.
3. Install and start it: `pwsh -File scripts/webos-deploy.ps1 -Tv <IP> -Passphrase <passphrase>`. Later just `scripts/webos-deploy.ps1`; `-Log` shows the TV log.

Without PowerShell and the webOS CLI, [webOS Dev Manager](https://github.com/webosbrew/dev-manager-desktop) installs the IPK from a release: add the TV by its IP address and passphrase, then install the file.

Developer mode lasts 1000 hours and is extended with a button in the Developer Mode app. If it runs out, webOS removes the apps installed in it, and Rustylight has to be installed again.

Remote: the arrows and OK move around the launcher, the Magic Remote pointer works as a mouse, **Back** goes back and the **red** button opens a tile's menu. In a session the arrows and OK move the host's cursor and click (hold OK for a right click; the session menu can switch them to keys). **Back** opens the session menu. USB and Bluetooth gamepads reach the host with rumble. Video goes to the TV's hardware decoder (NDL DirectMedia), H.264 and HEVC; sound is stereo.

## For developers

### Layout

| Folder | Purpose |
|---|---|
| `core/host` | Pairing, TLS, the catalog, mDNS |
| `core/stream` | RTSP, control, media, FEC, encryption, input |
| `core/app` | The session and profiles shared by all clients |
| `clients/launcher` | The Slint launcher for every platform: home with rows of computers and apps, pairing, profiles, settings |
| `clients/desktop` | Windows, macOS and Linux: the stream window, native decoders, the profile, `--viewer` for the launcher, packaging |
| `clients/android` | Android and Android TV: the launcher as a `NativeActivity`, the stream in `PlayerActivity`, the JNI crate in `jni/` |
| `clients/player-kit` | Shared SDL player parts: keyboard, mouse and gamepads (rumble, trigger effects, LED, sensors, battery) for desktop and webOS |
| `clients/tv` | Shared TV code: TV settings and pages, app files, the remote (an accelerating cursor), the session |
| `clients/webos` | LG TVs: launcher and session in one SDL2-webOS window, video and sound through NDL DirectMedia, IPK packaging |

`clients/desktop/src` is split by purpose: `player` (stream window and session), `input`, `media` (decoder, sound, microphone), `extras` (clipboard, file transfer), `launcher`, `config` (settings and the protected profile).

One repository is deliberate: a protocol change touches the core and every client in one pull request. CI is split by platform and runs on the changed paths.

### Build

You need stable Rust, CMake and a C/C++ compiler. The Rustyshine sources are needed only for the cross-project check. For SDL2 and Opus with CMake 4 set `CMAKE_POLICY_VERSION_MINIMUM=3.5`.

| Client | Command | Needs |
|---|---|---|
| Windows 11 x64 | `pwsh -File scripts/package-windows.ps1` | Visual Studio with C++ and the Windows SDK, PowerShell 7 |
| macOS 13+, Apple Silicon | `bash scripts/package-macos.sh` on a Mac | Xcode Command Line Tools |
| Linux x64 | `pwsh -File scripts/release/build-linux.ps1` | Docker; the image with Ubuntu 22.04, FFmpeg and Rust builds itself on the first run |
| Android and Android TV 10+ | `cd clients/android`, then `./gradlew :app:assemblePreview` | JDK 17+, the Android SDK, NDK 29.0, Rust targets `aarch64-linux-android`, `armv7-linux-androideabi` and `x86_64-linux-android` |
| LG webOS 22+ | `pwsh -File scripts/release/build-webos.ps1` | Docker; the image with the webOS SDK, SDL2-webOS, Rust and ares-cli builds itself on the first run |

To run the desktop client from a checkout on Windows, load the environment with `. ./scripts/env.ps1`, then `cargo run --locked -p rustylight --bin rustylight`. On macOS run the same Cargo command in a developer terminal. On Linux it needs the development packages `scripts/release/linux/Dockerfile` lists, with FFmpeg 6 or later. On Windows the command-line tool is `rustylight-cli.exe` from the MSI or the portable ZIP; `--help` lists `list`, `pair`, `stream` and `quit`.

**Android.** One APK is built per architecture, in `clients/android/app/build/outputs/apk/preview`. `-Prustylight.abis=arm64-v8a,x86_64` builds only some of them. The native media path (`AMediaCodec`, `AChoreographer`, AAudio) is the default; `-Prustylight.ndkMedia=false` builds an APK with only the Java path. The launcher draws through Skia. rust-skia ships prebuilt Skia only for `arm64-v8a` and `x86_64`, so the `armeabi-v7a` build downloads an archive from this repository's `skia-binaries-<version>` release. `clients/android/skia/build-armv7.sh` builds that archive in a Linux container; rebuild it, and refresh `clients/android/skia/LICENSE-skia.txt` from that Skia release, when `Cargo.lock` moves to another `skia-bindings`.

**Android signing.** A local preview is signed with the debug key. For a stable signature set `RUSTYLIGHT_ANDROID_KEYSTORE` to the keystore and `RUSTYLIGHT_ANDROID_STORE_PASSWORD`, `RUSTYLIGHT_ANDROID_KEY_ALIAS` and `RUSTYLIGHT_ANDROID_KEY_PASSWORD`; `-Prustylight.unsignedPreview=true` builds unsigned APKs. For `android-v*` tags CI first builds unsigned APKs; a separate `sign-android` job with no checkout and no Gradle aligns them for 16 KiB pages and signs them with the Android SDK tools. It needs the `android-signing` environment with required approval, the secrets `RUSTYLIGHT_ANDROID_KEYSTORE_BASE64`, `RUSTYLIGHT_ANDROID_STORE_PASSWORD`, `RUSTYLIGHT_ANDROID_KEY_ALIAS`, `RUSTYLIGHT_ANDROID_KEY_PASSWORD` and the variable `RUSTYLIGHT_ANDROID_CERT_SHA256`. Keep one signing certificate across updates. [Android app signing](https://developer.android.com/studio/publish/app-signing)

**Optional build setting.** `RUSTYLIGHT_UPDATE_FEED` turns on manual update checks: an HTTPS address returning JSON with `version` (SemVer) and `url` (an HTTPS release page).

**Translations.** The interface is translated with gettext catalogs in `clients/launcher/locales/<language>/LC_MESSAGES/rustylight-launcher.po`, shared by desktop, Android and TV. A new language is a new file, with no code changes; see `clients/launcher/locales/README.md`.

### Checks

All checks run from one script; run it before opening a pull request:

```powershell
pwsh -File scripts/check.ps1                                    # fmt, clippy, Rust and Python tests, cargo deny, Gradle tests and lint
pwsh -File scripts/check.ps1 -Android                           # plus three APKs and apksigner
pwsh -File scripts/check.ps1 -WebOS                             # plus armv7 clippy and tests under QEMU and the LG IPK (Docker)
pwsh -File scripts/check.ps1 -Interop -Rustyshine ../rustyshine # plus an end-to-end check against the host
pwsh -File scripts/check.ps1 -Linux                             # plus the Linux client and the core on Linux x64 and stream tests on arm64 under QEMU (Docker)
pwsh -File scripts/check.ps1 -Mac -MacKit <folder>              # plus cross clippy and a test build for macOS arm64
```

`-Interop` builds the Rustyshine protocol from a checkout next to this one. `core/host/tests/interop/run.ps1 -Rustyshine ../rustyshine -Loss 5` drops 5% of video packets and checks that FEC recovers them without a key frame request for every lost frame; `-Rfi` (Windows only) checks recovery through reference frame invalidation at 10% loss. With `-Viewer target/debug/rustylight.exe` the check runs the real viewer with a temporary profile and a synthetic scene on loopback. `scripts/test-windows-video.ps1 -Codec h264` (also `hevc` and `av1`) checks the hardware decoders.

Android TV in an emulator: `pwsh -File core/host/tests/android-lab/build.ps1 -Rustyshine ../rustyshine`, then `pwsh -File scripts/android-tv-smoke.ps1` (add `-ExpectNativeMedia` for a regular APK).

Receive benchmarks without a network: `cargo test --release -p rustylight-stream -- --ignored --nocapture receive_throughput fec_recovery_time`.

The real player is also driven by the Rustyshine lab (`scripts/lab` there). Its test hooks work only together with `RUSTYLIGHT_STREAM_SECONDS`: `RUSTYLIGHT_TEST_INPUT` plays a keyboard and mouse script through the same path as SDL events (commands in `clients/desktop/src/player/test_hooks.rs`), `RUSTYLIGHT_TEST_RECORD` records frames at the decoder input, `RUSTYLIGHT_RECORD_METRICS` turns on the JSONL log without a profile setting.

Debug switches: `RUSTYLIGHT_RFI=1` or `0` forces loss recovery through reference frame invalidation on or off. On the Mac `RUSTYLIGHT_MAC_CORE_IMAGE=1` presents through Core Image instead of the Metal shader, and `RUSTYLIGHT_MAC_DRAWABLES=2` gives the output layer two buffers instead of three. On webOS `RUSTYLIGHT_NDL_PTS=us|ns` sets frame timestamps for NDL, `RUSTYLIGHT_NDL_AV1=1` opens AV1 and `RUSTYLIGHT_DATA_DIR` sets another data folder.

## Contributing

Bug reports, fixes and translations are welcome. Read [CONTRIBUTING.md](.github/CONTRIBUTING.md) first: commits, pull requests and releases are written in English. Report vulnerabilities privately as described in [SECURITY.md](.github/SECURITY.md). Everyone taking part follows the [Code of Conduct](.github/CODE_OF_CONDUCT.md).

## License

Rustylight is free software under the [GNU General Public License v3.0 only](LICENSE). Third-party components and their licenses are listed in [THIRD-PARTY.md](docs/THIRD-PARTY.md). The interface is built with [Slint](https://slint.dev/) under its GPL-3.0-only option.

Code signing policy: how releases are signed, who approves a signature, and what the programs send over the network — [Code signing policy](https://affectman.github.io/rustyshine/en/about/code-signing/).

Rustylight is an independent project. It is not affiliated with or endorsed by NVIDIA, the Moonlight project or the Sunshine project. GameStream is a trademark of NVIDIA Corporation.

## Acknowledgements

[Moonlight Qt](https://github.com/moonlight-stream/moonlight-qt), [Moonlight iOS](https://github.com/moonlight-stream/moonlight-ios) and [Moonlight Android](https://github.com/moonlight-stream/moonlight-android) served as references for the protocol's behavior.
