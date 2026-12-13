from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[2] / "scripts" / "android-frame-times.ps1"
PERIOD = 16_666_666
NOT_YET = 9223372036854775807


def reading(frames):
    """What "dumpsys SurfaceFlinger --latency" prints: the refresh period, then for each frame
    the time it asked to be shown at, the time it was shown and the time it was ready."""
    return "".join(f"{line}\n" for line in [PERIOD, *("\t".join(map(str, frame)) for frame in frames)])


def frames(count, wait_ms, held=0, timed=True):
    """`count` frames a refresh apart, each shown `wait_ms` after it was handed over. Every
    `held`-th frame stays on the screen for a second refresh. A pacing that asks for no time
    leaves the first and the third column empty."""
    out, shown = [], 1_000_000_000_000
    for index in range(count):
        shown += PERIOD * (2 if held and index and index % held == 0 else 1)
        ready = shown - int(wait_ms * 1e6) if timed else 0
        out.append((ready, shown, ready))
    return out


def watch(shell, *readings):
    with tempfile.TemporaryDirectory() as tmp:
        for index, text in enumerate(readings):
            (Path(tmp) / f"reading-{index:03}.txt").write_text(text, encoding="utf-8")
        result = subprocess.run([shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(SCRIPT), "-Readings", tmp],
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120)
    return result.returncode, result.stdout.decode(errors="replace")


@unittest.skipUnless(sys.platform == "win32" and shutil.which("pwsh"), "reads a device from PowerShell 7 on Windows")
class AndroidFrameTimesTests(unittest.TestCase):
    def test_a_screen_that_shows_every_frame_repeats_none(self):
        code, output = watch("pwsh", reading(frames(120, 20)))
        self.assertEqual(code, 0, output)
        self.assertIn("    0     120     60.0        0  20.0 / 20.0 / 20.0", output)
        self.assertIn("2 s of the stream watched: 120 frames shown, 0 refreshes repeated a frame (0.00 a second)", output)

    def test_a_frame_that_stays_for_two_refreshes_is_a_repeat(self):
        # 29 of the 119 steps between frames are two refreshes long: 148 refreshes for 120 frames.
        code, output = watch("pwsh", reading(frames(120, 20)), reading(frames(120, 17, held=4)))
        self.assertEqual(code, 0, output)
        self.assertIn("    5     120     48.2       29  17.0 / 17.0 / 17.0", output)
        self.assertIn("4 s of the stream watched: 240 frames shown, 29 refreshes repeated a frame (6.52 a second)", output)

    def test_frames_that_asked_for_no_time_have_no_wait(self):
        code, output = watch("pwsh", reading(frames(120, 0, held=6, timed=False)))
        self.assertEqual(code, 0, output)
        # 19 of the 119 steps are two refreshes long: 138 refreshes for 120 frames.
        self.assertIn("    0     120     51.7       19  - / - / -", output)

    def test_frames_not_shown_yet_are_left_out(self):
        shown = frames(60, 25)
        waiting = [(shown[-1][1] + PERIOD, NOT_YET, shown[-1][1])]
        code, output = watch("pwsh", reading(shown + waiting))
        self.assertEqual(code, 0, output)
        self.assertIn("    0      60     60.0        0  25.0 / 25.0 / 25.0", output)

    def test_a_layer_without_frames_is_an_error(self):
        code, output = watch("pwsh", reading([(0, 0, 0)] * 127))
        self.assertEqual(code, 1, output)
        self.assertIn("The system had no times of frames", output)


if __name__ == "__main__":
    unittest.main()
