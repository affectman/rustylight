from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[2] / "scripts" / "android-device-stream.ps1"

# The player's lines of two streams of a still desktop to a television whose Wi-Fi radio leaves
# its channel every 1.2 s: a player that asked for a keyframe on every such pause, and one whose
# frames wait for the decoder.
BEFORE = """\
12-12 15:39:53.468  5845  5845 I Rustylight: Stream connected: audioChannels=2
12-12 15:39:58.484  5845 14486 I RustylightStats: elapsed_s=5.016 video_received_fps=29.705 video_rendered_callback_fps=22.727 video_submitted_fps=27.113 decoder_drops=4 reconnects=0
12-12 15:40:13.529  5845 14486 I RustylightStats: elapsed_s=20.062 video_received_fps=52.437 video_rendered_callback_fps=44.014 video_submitted_fps=47.852 decoder_drops=17 reconnects=0
12-12 15:40:53.604  5845 14486 I RustylightStats: elapsed_s=60.136 video_received_fps=57.470 video_rendered_callback_fps=49.438 video_submitted_fps=52.481 decoder_drops=51 reconnects=0
12-12 15:41:33.728  5845 14486 I RustylightStats: elapsed_s=100.260 video_received_fps=58.269 video_rendered_callback_fps=50.369 video_submitted_fps=53.521 decoder_drops=82 reconnects=0
"""
AFTER = """\
12-12 15:43:57.100  7012  7012 I Rustylight: Stream connected: audioChannels=2
12-12 15:43:57.300  7012  7012 I Rustylight: Wi-Fi Direct listening: the system is asked to stop it for the stream
12-12 15:43:57.400  7012  7012 I Rustylight: Wi-Fi Direct listening stopped for the stream
12-12 15:44:17.300  7012  7150 I RustylightStats: elapsed_s=20.169 video_received_fps=52.754 video_rendered_callback_fps=45.218 video_submitted_fps=52.705 decoder_drops=1 reconnects=0 input_waits=115 keyframe_requests=0 skipped_frames=0
12-12 15:45:47.600  7012  7150 I RustylightStats: elapsed_s=110.500 video_received_fps=58.679 video_rendered_callback_fps=51.357 video_submitted_fps=58.643 decoder_drops=4 reconnects=0 input_waits=663 keyframe_requests=0 skipped_frames=0
"""


def counted(shell, log, *arguments):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "logcat.txt"
        path.write_text(log, encoding="utf-8")
        result = subprocess.run([shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(SCRIPT), "-Log", str(path),
                                 *arguments], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120)
    return result.returncode, result.stdout.decode(errors="replace")


def row(output, name):
    line = next(line for line in output.splitlines() if line.startswith(name + "  "))
    return line[len(name):].strip()


@unittest.skipUnless(sys.platform == "win32" and shutil.which("pwsh"), "drives a device from PowerShell 7 on Windows")
class AndroidDeviceStreamTests(unittest.TestCase):
    def test_a_span_of_the_stream_is_the_difference_between_its_ends(self):
        code, output = counted("pwsh", BEFORE)
        self.assertEqual(code, 0, output)
        self.assertIn("80 s counted, after its first 20 s", output)
        self.assertEqual(row(output, "received, frames/s"), "59.7", output)
        self.assertEqual(row(output, "decoded, frames/s"), "54.9", output)
        # The mean, and the worst and the best of the spans between the player's lines.
        self.assertEqual(row(output, "shown, frames/s"), "52.0 (51.8 to 52.2 over spans of 40 s)", output)
        self.assertEqual(row(output, "frames dropped"), "65 (0.81/s)", output)
        # This player does not count what the pauses cost.
        self.assertNotIn("keyframes asked for", output)

    def test_a_player_that_counts_pauses_says_what_they_cost(self):
        code, output = counted("pwsh", AFTER)
        self.assertEqual(code, 0, output)
        self.assertIn("90 s counted, after its first 20 s", output)
        self.assertEqual(row(output, "received, frames/s"), "60.0", output)
        self.assertEqual(row(output, "decoded, frames/s"), "60.0", output)
        self.assertEqual(row(output, "shown, frames/s"), "52.7", output)
        self.assertEqual(row(output, "frames dropped"), "3 (0.03/s)", output)
        self.assertEqual(row(output, "frames that waited for the decoder"), "548 (6.07/s)", output)
        self.assertEqual(row(output, "keyframes asked for"), "0", output)
        self.assertEqual(row(output, "frames discarded waiting for them"), "0", output)
        self.assertIn("\nWi-Fi Direct listening stopped for the stream", output)

    def test_the_start_of_the_stream_left_out_can_be_longer(self):
        code, output = counted("pwsh", BEFORE, "-Settle", "60")
        self.assertEqual(code, 0, output)
        self.assertIn("40 s counted, after its first 60 s", output)

    def test_a_log_without_the_players_counters_is_an_error(self):
        code, output = counted("pwsh", BEFORE.splitlines()[0] + "\n")
        self.assertEqual(code, 1, output)
        self.assertIn("logged no counters past the first 20 s", output)


if __name__ == "__main__":
    unittest.main()
