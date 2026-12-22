"""Write the third-party notices of one release target into a single text file.

Usage: python scripts/package-notices.py <rust-target> <output-file> [<package>]

The file names every Rust crate the client package links for that target, as
`cargo tree -e normal` lists them, and reproduces its license files. The package is
rustylight-android for Android targets, rustylight-webos for armv7 webOS, and
rustylight (the desktop client) otherwise.
Identical texts (most Apache-2.0 copies) are written once with the list of crates
that ship them. Native libraries built into the client (Skia, SDL2, libopus) and the
bundled Fira Sans fonts get their own sections.
"""
import hashlib
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NOTICE_PREFIXES = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT", "UNLICENSE")
# skia-bindings downloads prebuilt Skia and ships no license text in its crate, so the
# text of the Skia release it uses (m157) is kept in the repository.
SKIA_LICENSE = ROOT / "clients" / "android" / "skia" / "LICENSE-skia.txt"
# What the toolbox of the Linux client (scripts/release/linux) builds or puts into the package.
LINUX_DESKTOP = "x86_64-unknown-linux-gnu"
LINUX_LICENSES = Path("/opt/licenses")

HEADER = """Rustylight third-party notices

Rustylight is free software, licensed under the GNU General Public License
version 3 only (GPL-3.0-only); see LICENSE. It is not affiliated with or endorsed
by NVIDIA or the Moonlight project.

The client includes the components below, each under its own license.
"""

SKIA_NOTE = """Skia is built with the third-party libraries it bundles, which may include
FreeType, HarfBuzz, ICU, libpng, zlib, libjpeg-turbo, libwebp, Expat and Wuffs,
each under its own permissive license.
Portions of this software are copyright (c) The FreeType Project
(www.freetype.org). All rights reserved.
"""


def rule(title):
    return f"\n{'=' * 78}\n{title}\n{'=' * 78}\n\n"


def read(path):
    return path.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip() + "\n"


def client_package(target):
    if "android" in target:
        return "rustylight-android"
    if target.startswith("armv7-unknown-linux"):
        return "rustylight-webos"
    return "rustylight"


def linked_packages(target, root_name):
    """Packages the client package links for the target.

    `cargo tree -p` resolves features for that one package, as its build does;
    `cargo metadata` would unify the features of the whole workspace and, for
    example, pull Android's Skia renderer into the desktop and TV clients.
    """
    tree = subprocess.check_output(
        ["cargo", "tree", "--locked", "-p", root_name, "--target", target, "-e", "normal",
         "--prefix", "none", "-f", "{p}"],
        cwd=ROOT, encoding="utf-8",
    )
    linked = set()
    for line in tree.splitlines():
        fields = line.split()
        if len(fields) >= 2 and fields[1].startswith("v"):
            linked.add((fields[0], fields[1][1:]))
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1"], cwd=ROOT,
    ))
    packages = [p for p in metadata["packages"] if (p["name"], p["version"]) in linked]
    if not any(p["name"] == root_name for p in packages):
        raise ValueError(f"workspace package {root_name} not found")
    return packages


def native_sections(packages, target):
    """Sections for the native code the -sys crates build in, keyed by crate name."""
    sections = []
    by_name = {package["name"]: Path(package["manifest_path"]).parent for package in packages}
    if "skia-bindings" in by_name:
        sections.append(("Skia (Google), BSD-3-Clause", read(SKIA_LICENSE) + "\n" + SKIA_NOTE))
    if "sdl2-sys" in by_name:
        sections.append(("SDL2, zlib license", read(by_name["sdl2-sys"] / "SDL" / "LICENSE.txt")))
    if target == LINUX_DESKTOP:
        sections += [(title, read(LINUX_LICENSES / name)) for title, name in (
            ("FFmpeg (libavcodec, libavutil), LGPL-2.1-or-later", "ffmpeg.txt"),
            ("dav1d, BSD-2-Clause", "dav1d.txt"),
            ("libva, MIT", "libva.txt"),
            ("AppImage runtime, MIT and the licenses of the libraries in it", "appimage-runtime.txt"),
        )]
    if "opusic-sys" in by_name:
        copying = next(iter(sorted(by_name["opusic-sys"].rglob("COPYING"))), None)
        if copying is None:
            raise FileNotFoundError("libopus COPYING not found in opusic-sys")
        sections.append(("libopus, BSD-3-Clause", read(copying)))
    fonts = ROOT / "clients" / "launcher" / "ui" / "fonts" / "OFL.txt"
    sections.append(("Fira Sans and Fira Sans Extra Condensed, SIL Open Font License 1.1", read(fonts)))
    return sections


def main(target, output, package=None):
    packages = linked_packages(target, package or client_package(target))
    external = sorted((p for p in packages if p["source"]), key=lambda p: (p["name"], p["version"]))

    texts = {}  # digest -> [text, [crates]]
    unlicensed = []
    for package in external:
        label = f"{package['name']} {package['version']} ({package.get('license') or 'see repository'})"
        root = Path(package["manifest_path"]).parent
        files = [p for p in sorted(root.iterdir()) if p.is_file() and p.name.upper().startswith(NOTICE_PREFIXES)]
        if not files:
            unlicensed.append(label)
            continue
        for path in files:
            text = read(path)
            digest = hashlib.sha256(text.encode()).hexdigest()
            entry = texts.setdefault(digest, [text, []])
            if label not in entry[1]:
                entry[1].append(label)

    parts = [HEADER]
    for title, text in native_sections(packages, target):
        parts.append(rule(title) + text)
    parts.append(rule(f"Rust crates for {target}"))
    for text, crates in texts.values():
        parts.append("Used by: " + ", ".join(crates) + "\n\n" + text + "\n" + "-" * 78 + "\n")
    if unlicensed:
        parts.append(rule("Crates without a license file in their package; the license is as declared")
                     + "\n".join(unlicensed) + "\n")

    output = Path(output)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text("".join(parts), encoding="utf-8", newline="\n")
    print(f"{output}: {len(external)} crates, {len(texts)} distinct license texts")


if __name__ == "__main__":
    if len(sys.argv) not in (3, 4):
        sys.exit(__doc__)
    main(*sys.argv[1:])
