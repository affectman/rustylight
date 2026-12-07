import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location("compare_clients", Path(__file__).resolve().parents[1] / "compare-clients.py")
bench = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(bench)


class ComparisonTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.directory = Path(self.temp.name)
        self.manifest = self.directory / "run.json"
        self.config = {"conditions": dict.fromkeys(bench.CONDITIONS, 60), "moonlight_client": "qt",
                       "external_source": "same clock and system trace", "pairs": []}
        self.config["conditions"]["codec"] = "H.264"
        for i in range(3):
            pair = {"order": list(bench.CLIENTS[::1 if i % 2 == 0 else -1])}
            for name in bench.CLIENTS:
                path = f"{i}-{name}"
                pair[name] = {"seconds": 300, "log": path + ".log", "external_csv": path + ".csv"}
                text = ("elapsed_s=5 video_received_fps=10 video_present_submissions_fps=9\n"
                        "elapsed_s=300 video_received_fps=60 video_present_submissions_fps=58 "
                        "video_presented_fps=57 reconnects=0") if name == "rustylight" else (
                        "Rendering frame rate: 10 FPS\nGlobal video stats\nRendering frame rate: 59 FPS\n")
                (self.directory / (path + ".log")).write_text(text)
                (self.directory / (path + ".csv")).write_text(
                    "elapsed_s,cpu_pct,displayed_frames\n0,0,100\n100,10,6000\n"
                    f"300,{20 if name == 'moonlight' else 17},{17800 if name == 'moonlight' else 17950}\n")
            self.config["pairs"].append(pair)

    def read(self):
        self.manifest.write_text(json.dumps(self.config))
        return bench.report(self.manifest)

    def test_cpu_is_weighted_and_submissions_are_separate_from_display(self):
        result = self.read()
        self.assertEqual(result["status"], "paired_external_measurements")
        self.assertAlmostEqual(result["paired_external_metrics"]["cpu_pct"]["rustylight_minus_moonlight"]["median"], -2)
        self.assertEqual(result["paired_external_metrics"]["displayed_fps"]["rustylight"]["median"], 59.5)
        stats = result["stage_statistics_by_client"]
        self.assertEqual(stats["rustylight"]["video_present_submissions_fps"]["median"], 58)
        self.assertEqual(stats["rustylight"]["video_presented_fps"]["median"], 57)
        self.assertEqual(stats["moonlight"]["rendering_fps"]["median"], 59)

    def test_android_missing_stats_do_not_turn_into_zeroes(self):
        self.config["moonlight_client"] = "android"
        for pair in self.config["pairs"]:
            for name in bench.CLIENTS:
                del pair[name]["external_csv"]
            del pair["moonlight"]["log"]
        result = self.read()
        self.assertEqual(result["status"], "no_shared_external_measurement")
        self.assertEqual(result["paired_external_metrics"], {})
        self.assertEqual(result["stage_statistics_by_client"]["moonlight"], {})
        self.assertTrue(result["pairs"][0]["moonlight"]["notes"])

    def test_rejects_reuse_and_short_intervals(self):
        pair = self.config["pairs"][1]
        pair["moonlight"]["seconds"] = 10
        with self.assertRaisesRegex(ValueError, "299"):
            self.read()
        pair["moonlight"]["seconds"] = 300
        pair["moonlight"]["log"] = self.config["pairs"][0]["moonlight"]["log"]
        with self.assertRaisesRegex(ValueError, "reused"):
            self.read()

    def test_external_counts_cannot_jump_back_or_claim_missing_interval(self):
        log = self.directory / self.config["pairs"][0]["moonlight"]["external_csv"]
        log.write_text("elapsed_s,displayed_frames\n0,0\n2,120\n300,100\n")
        with self.assertRaisesRegex(ValueError, "monotonic"):
            self.read()
        log.write_text("elapsed_s,displayed_frames\n10,0\n300,100\n")
        with self.assertRaisesRegex(ValueError, "complete interval"):
            self.read()

    def test_multiple_session_logs_are_rejected(self):
        self.assertRaises(ValueError, bench.moonlight_stats, "Global video stats\nGlobal video stats", "qt")
        self.assertRaises(ValueError, bench.rust_stats,
                          "elapsed_s=50 video_received_fps=60\nelapsed_s=1 video_received_fps=60", 300)

    def test_diagnostic_jsonl_preserves_unknown_presented_fps_and_summary(self):
        records = [
            {"type": "header", "schema_version": 1},
            {"type": "event", "event": "stream_started", "elapsed_s": 0},
            {"type": "sample", "elapsed_s": 1, "video_received_fps": 60, "video_presented_fps": None},
            {"type": "summary", "elapsed_s": 300, "video_received_fps": 59.8, "video_presented_fps": None},
        ]
        row, warnings = bench.rust_stats("\n".join(map(json.dumps, records)), 300)
        self.assertEqual(row["video_received_fps"], 59.8)
        self.assertNotIn("video_presented_fps", row)
        self.assertEqual(warnings, [])
        with self.assertRaisesRegex(ValueError, "multiple"):
            bench.rust_stats("\n".join(map(json.dumps, records + records)), 300)

    def test_mismatched_negotiated_profile_is_reported(self):
        conditions = {"width": 1920, "height": 1080, "fps": 60, "codec": "H.264"}
        bench.check_negotiated_mode("Video stream is 1920x1080x60 (format 0x1)", conditions)
        with self.assertRaisesRegex(ValueError, "negotiated"):
            bench.check_negotiated_mode("Video stream is 1920x1080x60 (format 0x100)", conditions)

    def test_moonlight_hdr_uses_the_ten_bit_format(self):
        conditions = {"width": 2560, "height": 1440, "fps": 120, "codec": "HEVC", "hdr": True}
        self.assertTrue(bench.check_negotiated_mode("Video stream is 2560x1440x120 (format 0x200)", conditions))
        with self.assertRaisesRegex(ValueError, "negotiated"):
            bench.check_negotiated_mode("Video stream is 2560x1440x120 (format 0x100)", conditions)

    def test_android_reports_use_the_same_statistics(self):
        conditions = {"width": 1920, "height": 1080, "fps": 60, "bitrate_kbps": 20000, "codec": "HEVC"}
        records = [
            {"type": "header", "schema_version": 1, "os": "android",
             "profile": {"width": 1920, "height": 1080, "fps": 60, "bitrate_kbps": 20000, "codec": "hevc",
                         "hdr": False}},
            {"type": "summary", "elapsed_s": 300, "video_received_fps": 59.9, "video_submitted_fps": 59.5,
             "video_decoder_drops": 2, "reconnect_count": 0, "control_rtt_ms": None},
        ]
        row, warnings = bench.rust_stats("\n".join(map(json.dumps, records)), 300, conditions)
        self.assertEqual(warnings, [])
        self.assertEqual(row["video_present_submissions_fps"], 59.5)
        self.assertEqual(row["decoder_drops"], 2)
        self.assertEqual(row["reconnects"], 0)
        records[0]["profile"]["codec"] = "h264"
        with self.assertRaisesRegex(ValueError, "Rustylight.*codec"):
            bench.rust_stats("\n".join(map(json.dumps, records)), 300, conditions)

    def test_mismatched_rustylight_profile_blocks_the_comparison(self):
        conditions = self.config["conditions"]
        profile = {key: conditions[key] for key in ("width", "height", "fps", "bitrate_kbps")}
        records = [
            {"type": "header", "schema_version": 1, "profile": profile,
             "requested_video": {"hdr": False, "chroma_444": False}},
            {"type": "summary", "elapsed_s": 300, "video_codec": "hevc"},
        ]
        log = self.directory / self.config["pairs"][0]["rustylight"]["log"]
        log.write_text("\n".join(map(json.dumps, records)))
        with self.assertRaisesRegex(ValueError, "Rustylight.*codec"):
            self.read()
        records[1]["video_codec"] = "h264"
        log.write_text("\n".join(map(json.dumps, records)))
        self.assertEqual(self.read()["pairs"][0]["rustylight"]["notes"], [])
        records[0]["requested_video"]["hdr"] = True
        log.write_text("\n".join(map(json.dumps, records)))
        with self.assertRaisesRegex(ValueError, "Rustylight.*hdr"):
            self.read()
        records[0]["requested_video"]["hdr"] = False
        profile["height"] = 1080
        log.write_text("\n".join(map(json.dumps, records)))
        with self.assertRaisesRegex(ValueError, "Rustylight.*height"):
            self.read()


if __name__ == "__main__":
    unittest.main()
