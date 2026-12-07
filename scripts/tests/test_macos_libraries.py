import importlib.util
from pathlib import Path
import struct
import unittest

SPEC = importlib.util.spec_from_file_location(
    "macos_libraries", Path(__file__).resolve().parents[1] / "check-macos-libraries.py"
)
checker = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(checker)


def executable(*dependencies, cpu=0x0100000C):
    commands = bytearray()
    for command, name in dependencies:
        payload = name.encode() + b"\0"
        size = (24 + len(payload) + 7) & ~7
        commands.extend(struct.pack("<6I", command, size, 24, 0, 0, 0))
        commands.extend(payload.ljust(size - 24, b"\0"))
    return struct.pack("<8I", 0xFEEDFACF, cpu, 0, 2, len(dependencies), len(commands), 0, 0) + bytes(commands)


class MacOSLibraryTests(unittest.TestCase):
    def test_distinct_system_install_names_are_accepted(self):
        names = ["/usr/lib/libSystem.B.dylib", "/System/Library/Frameworks/AppKit.framework/Versions/C/AppKit"]
        self.assertEqual(checker.check_libraries(executable((0x0C, names[0]), (0x80000018, names[1]))), names)

    def test_duplicate_install_name_is_rejected_across_command_types(self):
        name = "/usr/lib/libobjc.A.dylib"
        for command in checker.DYLIB_COMMANDS:
            with self.subTest(command=command), self.assertRaisesRegex(ValueError, "duplicate dylib"):
                checker.check_libraries(executable((0x0C, name), (command, name)))

    def test_private_build_dependencies_are_rejected(self):
        with self.assertRaisesRegex(ValueError, "unbundled dependency"):
            checker.check_libraries(executable((0x0C, "/opt/homebrew/lib/libSDL2.dylib")))

    def test_architecture_and_truncation_are_checked(self):
        dependency = (0x0C, "/usr/lib/libSystem.B.dylib")
        with self.assertRaisesRegex(ValueError, "arm64"):
            checker.check_libraries(executable(dependency, cpu=0x01000007))
        with self.assertRaisesRegex(ValueError, "truncated"):
            checker.check_libraries(executable(dependency)[:-1])
