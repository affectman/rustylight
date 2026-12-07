# Product

<!-- impeccable:product-schema 1 -->

## Platform

adaptive

Desktop (Windows 11 x64, macOS 13+ Apple Silicon) with a Slint launcher, Android 10+ phone/tablet and Android TV share the same Slint launcher (`clients/launcher`); only the Android stream activity is Kotlin (Compose for the in-stream menu). The stream window is a separate native process and is out of scope for launcher design.

## Users

Public product: people who stream their own Windows PC to another device — a laptop, a Mac, a phone, a TV. Two situations dominate: sitting at a desk and wanting the remote computer's desktop for work, and sitting on a couch with a gamepad wanting a game on the TV. They know what "their PC" is, but not necessarily what GameStream, PIN pairing, mDNS or VPN mean.

## Product Purpose

Rustylight connects to a PC running Rustyshine (or stock Sunshine) and shows its desktop or games with low latency. Success: from opening the app to being inside the desktop or game in one or two actions, and the first-time pairing understood without documentation.

## Positioning

A Moonlight-compatible client built on one Rust core shared by every platform, paired with its own host Rustyshine. The pair can grow features neither Moonlight nor Sunshine have. Security is strict by default: full encryption on public/CGNAT routes, pinned host certificate.

## Operating Context

- Typical catalog: 2–5 apps per host — Desktop, Steam Big Picture, a couple of games. The launcher is not a large game library.
- Typically 1–2 host PCs per user, reachable over LAN (auto-discovered via mDNS) and/or VPN (added manually by address).
- Input: mouse/keyboard on desktop, touch on phone, D-pad remote or gamepad on TV and on the couch with a laptop.
- Host states that matter: online, offline/asleep (Wake-on-LAN possible when MAC known), needs pairing (PIN shown in the client, entered on the host), busy with a running session (resume or end).

## Capabilities and Constraints

- Pairing: client shows a 4-digit PIN, the user enters it in the Rustyshine/Sunshine host panel.
- Stream profile: resolution, FPS, bitrate (auto or manual), codec (H.264/HEVC/AV1, gated by host and hardware), HDR10, audio layout (stereo/5.1/7.1), 4:4:4. Codec/HDR availability depends on host, decoder and display.
- Resume: a running session on the host can be resumed or ended; switching apps asks for confirmation.
- Diagnostics: metrics overlay hotkey, optional per-session JSONL reports.
- Localization: Russian and English UI (`clients/launcher/src/locale.rs`).
- Gamepad navigation in the desktop launcher exists via SDL (`clients/desktop/src/launcher/navigation.rs`).
- Hidden apps, host rename, forget host, update check, Discord presence exist and must survive the redesign.

## Brand Commitments

Name "Rustylight". Existing app icon `clients/desktop/packaging/macos/Rustylight.icns` and Android `ic_launcher.xml` / `tv_banner.xml`. No binding palette or typography.

## Evidence on Hand

App cover art comes from the host's catalog (`/appasset`). No screenshots of real games may be fabricated in production UI; mockups use neutral placeholders. No user testimonials, benchmarks or performance claims exist — do not claim lower latency than Moonlight.

## Product Principles

1. One or two actions to the desktop or the game; the last session is always one action away.
2. Every screen fully operable with a gamepad or a TV remote, not only a mouse.
3. Explain the unfamiliar (PIN, VPN address, codec fallback) in place, in plain words, at the moment it matters.
4. Presets first, raw stream parameters behind "Advanced".
5. The same mental model on desktop, phone and TV.

## Accessibility & Inclusion

Visible focus everywhere (couch distance, 3 m from a TV). Text readable at 10-foot distance in couch/TV mode. Russian strings are ~30% longer than English — layouts must not truncate them.
