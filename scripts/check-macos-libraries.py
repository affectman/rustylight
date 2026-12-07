"""Check dylib load commands in the thin Apple Silicon release executable."""
import argparse
from pathlib import Path, PurePosixPath
import struct
import sys


MACH_HEADER_64 = struct.Struct("<8I")
MH_MAGIC_64 = 0xFEEDFACF
CPU_TYPE_ARM64 = 0x0100000C
MH_EXECUTE = 2
DYLIB_COMMANDS = {
    0x0C: "LC_LOAD_DYLIB",
    0x80000018: "LC_LOAD_WEAK_DYLIB",
    0x8000001F: "LC_REEXPORT_DYLIB",
    0x20: "LC_LAZY_LOAD_DYLIB",
    0x80000023: "LC_LOAD_UPWARD_DYLIB",
}


def check_libraries(binary):
    if len(binary) < MACH_HEADER_64.size:
        raise ValueError("truncated Mach-O header")
    magic, cpu, _, kind, count, commands_size, _, _ = MACH_HEADER_64.unpack_from(binary)
    if (magic, cpu, kind) != (MH_MAGIC_64, CPU_TYPE_ARM64, MH_EXECUTE):
        raise ValueError("expected a thin arm64 Mach-O executable")
    offset = MACH_HEADER_64.size
    end = offset + commands_size
    if end > len(binary):
        raise ValueError("truncated Mach-O load commands")
    libraries = {}
    for _ in range(count):
        if offset + 8 > end:
            raise ValueError("missing load command")
        command, size = struct.unpack_from("<II", binary, offset)
        if size < 8 or size % 8 or offset + size > end:
            raise ValueError("invalid load command size")
        if command in DYLIB_COMMANDS:
            if size < 24:
                raise ValueError("truncated dylib command")
            name_offset, = struct.unpack_from("<I", binary, offset + 8)
            if not 24 <= name_offset < size:
                raise ValueError("invalid dylib install name offset")
            raw_name = binary[offset + name_offset:offset + size]
            terminator = raw_name.find(b"\0")
            if terminator == -1:
                raise ValueError("unterminated dylib install name")
            name = raw_name[:terminator].decode("utf-8")
            if not name.startswith(("/System/Library/", "/usr/lib/")) or ".." in PurePosixPath(name).parts:
                raise ValueError(f"unbundled dependency: {name}")
            if name in libraries:
                raise ValueError(f"duplicate dylib: {name} ({libraries[name]} and {DYLIB_COMMANDS[command]})")
            libraries[name] = DYLIB_COMMANDS[command]
        offset += size
    if offset != end:
        raise ValueError("load command count and size disagree")
    if not libraries:
        raise ValueError("missing system dylib dependencies")
    return list(libraries)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path)
    args = parser.parse_args()
    try:
        libraries = check_libraries(args.executable.read_bytes())
    except (OSError, ValueError) as error:
        print(f"{args.executable}: {error}", file=sys.stderr)
        return 1
    print(f"Verified {len(libraries)} unique system dylibs in {args.executable}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
