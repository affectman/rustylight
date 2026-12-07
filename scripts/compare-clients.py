"""Compare three paired Rustylight and Moonlight runs captured on one device."""
import argparse
import csv
import json
import math
from pathlib import Path
import re
from statistics import median
import sys
import time

CLIENTS = ("rustylight", "moonlight")
CONDITIONS = ("device", "os", "host_build", "rustylight_build", "moonlight_build", "scene", "network", "codec", "width", "height",
              "fps", "refresh_hz", "bitrate_kbps")
RUST_STATS = {"elapsed_s", "video_received_fps", "video_present_submissions_fps",
              "video_presented_fps", "video_rendered_callback_fps", "decode_and_submit_avg_ms", "video_complete",
              "video_queue_drops", "audio_queue_drops", "video_queue_avg_ms", "reconnects",
              "decoder_drops"}
# The Android client names a few of the same statistics differently.
ANDROID_STATS = {"video_decoder_drops": "decoder_drops", "reconnect_count": "reconnects",
                 "video_submitted_fps": "video_present_submissions_fps"}
QT_STATS = {
    "Incoming frame rate from network": ("incoming_fps", "FPS"),
    "Decoding frame rate": ("decoding_fps", "FPS"),
    "Rendering frame rate": ("rendering_fps", "FPS"),
    "Frames dropped by your network connection": ("network_drop_pct", "%"),
    "Frames dropped due to network jitter": ("jitter_drop_pct", "%"),
    "Average decoding time": ("decode_ms", "ms"),
    "Average frame queue delay": ("queue_ms", "ms"),
    "Average rendering time (including monitor V-sync latency)": ("render_ms", "ms"),
}
# DecoderRendererSetup format IDs from moonlight-common-c's Limelight.h.
QT_FORMATS = {
    ("h264", False, False): 0x1, ("h264", False, True): 0x4,
    ("hevc", False, False): 0x100, ("hevc", True, False): 0x200,
    ("hevc", False, True): 0x400, ("hevc", True, True): 0x800,
    ("av1", False, False): 0x1000, ("av1", True, False): 0x2000,
    ("av1", False, True): 0x4000, ("av1", True, True): 0x8000,
}


def number(value, name):
    n = float(value)
    if not math.isfinite(n) or n < 0:
        raise ValueError(f"{name} must be finite and nonnegative")
    return n


def video_mode(conditions):
    codec = conditions["codec"]
    if not isinstance(codec, str):
        raise ValueError("codec must be a name")
    codec = codec.lower().replace(".", "")
    codec = "hevc" if codec == "h265" else codec
    hdr = conditions.get("hdr", False)
    chroma = conditions.get("chroma_444", False)
    if type(hdr) is not bool or type(chroma) is not bool:
        raise ValueError("hdr and chroma_444 must be JSON booleans")
    mode = (codec, hdr, chroma)
    if mode not in QT_FORMATS:
        raise ValueError("unsupported codec and color mode in the manifest")
    return mode


def rust_stats(log, seconds, conditions=None):
    rows = []
    warnings = []
    headers = 0
    header_fields = set()
    codec_seen = False
    if conditions is not None:
        codec, hdr, chroma = video_mode(conditions)
        expected_profile = {key: int(conditions[key]) for key in ("width", "height", "fps", "bitrate_kbps")}
        expected_color = {"hdr": hdr, "chroma_444": chroma}
    for line in log.splitlines():
        if line.lstrip().startswith("{"):
            record = json.loads(line)
            if record.get("type") == "header":
                headers += 1
                if headers > 1:
                    raise ValueError("multiple Rustylight sessions in one log")
                if conditions is not None and record.get("os") == "android":
                    # Android keeps codec and HDR in the profile and streams only 4:2:0.
                    profile = record.get("profile", {})
                    if "codec" in profile:
                        if profile["codec"] != codec:
                            raise ValueError("Rustylight video codec differs from the manifest")
                        codec_seen = True
                    if "hdr" in profile:
                        if profile["hdr"] != hdr:
                            raise ValueError("Rustylight hdr differs from the manifest")
                        header_fields.add("hdr")
                    if chroma:
                        raise ValueError("Rustylight chroma_444 differs from the manifest")
                    header_fields.add("chroma_444")
                if conditions is not None:
                    for group, expected in (("profile", expected_profile), ("requested_video", expected_color)):
                        fields = record.get(group, {})
                        for key, value in expected.items():
                            if key in fields:
                                if fields[key] != value:
                                    raise ValueError(f"Rustylight {key} differs from the manifest")
                                header_fields.add(key)
                continue
            if record.get("type") not in ("sample", "summary"):
                continue
            if conditions is not None and record.get("video_codec") is not None:
                if record["video_codec"] != codec:
                    raise ValueError("Rustylight video codec differs from the manifest")
                codec_seen = True
            row = {ANDROID_STATS.get(key, key): number(value, key) for key, value in record.items()
                   if ANDROID_STATS.get(key, key) in RUST_STATS and value is not None}
        else:
            if "video_received_fps=" not in line:
                continue
            row = {k: number(v, k) for k, v in re.findall(r"\b(\w+)=([^\s,]+)", line)
                   if k in RUST_STATS}
        if rows and "elapsed_s" in row and row["elapsed_s"] < rows[-1].get("elapsed_s", 0):
            raise ValueError("Rustylight elapsed time restarted; use a single uninterrupted run per log")
        rows.append(row)
    if conditions is not None and (not codec_seen or header_fields != expected_profile.keys() | expected_color.keys()):
        warnings.append("Rustylight log does not establish all requested profile fields and the selected codec")
    if not rows:
        return {}, warnings + ["No Rustylight cumulative statistics in the captured log"]
    last = rows[-1]
    if "elapsed_s" not in last or abs(seconds - last["elapsed_s"]) > 6:
        warnings.append("Rustylight final sample does not establish full interval coverage")
    if last.get("reconnects", 0):
        warnings.append("Rustylight reconnected during the measured interval")
    return last, warnings


def moonlight_stats(log, variant):
    if variant == "android":
        # Logcat and the performance overlay expose different metrics across Android builds.
        return {}, ["Moonlight Android stage statistics unavailable in comparable global-log format"]
    if variant != "qt":
        raise ValueError("moonlight_client must be qt or android")
    parts = re.split(r"Global video stats", log, flags=re.IGNORECASE)
    if len(parts) == 1:
        return {}, ["Moonlight Qt global video summary missing; close the stream before collecting the log"]
    if len(parts) != 2:
        raise ValueError("multiple Moonlight sessions in one log")
    stats = {}
    for label, (key, unit) in QT_STATS.items():
        matches = re.findall(re.escape(label) + r":\s*(\d+(?:\.\d+)?)\s*" + re.escape(unit), parts[1])
        if len(matches) > 1:
            raise ValueError(f"multiple Moonlight global values for {label}")
        if matches:
            stats[key] = number(matches[0], key)
    return stats, [] if stats else ["Moonlight global summary contains no recognized English metrics"]


def check_negotiated_mode(log, conditions):
    modes = re.findall(r"Video stream is (\d+)x(\d+)x(\d+) \(format (0x[0-9a-f]+)\)", log, re.I)
    if not modes:
        return False
    requested = tuple(int(conditions[k]) for k in ("width", "height", "fps"))
    expected_format = QT_FORMATS[video_mode(conditions)]
    for width, height, fps, fmt in modes:
        if (int(width), int(height), int(fps)) != requested or int(fmt, 16) != expected_format:
            raise ValueError("Moonlight negotiated a stream mode different from the manifest")
    return True


def external(path, seconds):
    with path.open(newline="", encoding="utf-8-sig") as source:
        reader = csv.DictReader(source)
        fields = set(reader.fieldnames or [])
        metrics = fields & {"cpu_pct", "displayed_frames"}
        if "elapsed_s" not in fields or not metrics:
            raise ValueError(f"{path}: expected elapsed_s and cpu_pct or displayed_frames")
        rows = [{k: number(row[k], k) for k in metrics | {"elapsed_s"}} for row in reader]
    if len(rows) < 2 or rows[0]["elapsed_s"] != 0 or abs(rows[-1]["elapsed_s"] - seconds) > 1:
        raise ValueError(f"{path}: external trace must cover the complete interval starting at 0")
    duration = rows[-1]["elapsed_s"]
    cpu_area = 0.0
    for a, b in zip(rows, rows[1:]):
        dt = b["elapsed_s"] - a["elapsed_s"]
        if dt <= 0:
            raise ValueError(f"{path}: timestamps must increase")
        if "cpu_pct" in metrics:
            if max(a["cpu_pct"], b["cpu_pct"]) > 100:
                raise ValueError(f"{path}: normalize process CPU to total logical CPU capacity")
            # Each sample is a mean over the preceding interval.
            cpu_area += dt * b["cpu_pct"]
        if "displayed_frames" in metrics and (b["displayed_frames"] < a["displayed_frames"] or
                not b["displayed_frames"].is_integer() or not a["displayed_frames"].is_integer()):
            raise ValueError(f"{path}: displayed frame counts must be monotonic integers")
    result = {}
    if "cpu_pct" in metrics:
        result["cpu_pct"] = cpu_area / duration
    if "displayed_frames" in metrics:
        result["displayed_fps"] = (rows[-1]["displayed_frames"] - rows[0]["displayed_frames"]) / duration
    return result


def distribution(values):
    return {"median": median(values), "min": min(values), "max": max(values)}


def capture_cpu(argv):
    parser = argparse.ArgumentParser(description="Capture process CPU on the local Windows/macOS client")
    parser.add_argument("--pid", required=True, type=int)
    parser.add_argument("--seconds", type=int, default=300)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args(argv)
    if args.seconds <= 0:
        parser.error("--seconds must be positive")
    try:
        import psutil
    except ImportError:
        parser.exit(2, "CPU capture requires Python psutil on the client\n")
    try:
        process = psutil.Process(args.pid)
        logical = psutil.cpu_count(logical=True)
        if not logical:
            raise ValueError("number of logical CPUs unavailable")
        def cpu_time():
            sample = process.cpu_times()
            return sample.user + sample.system
        with args.out.open("x", newline="", encoding="utf-8") as output:
            writer = csv.writer(output)
            writer.writerow(("elapsed_s", "cpu_pct"))
            writer.writerow(("0", "0"))
            previous_cpu = cpu_time()
            start = previous = time.monotonic()
            for tick in range(1, args.seconds + 1):
                time.sleep(max(0, start + tick - time.monotonic()))
                current_cpu = cpu_time()
                current = time.monotonic()
                cpu = 100 * (current_cpu - previous_cpu) / ((current - previous) * logical)
                writer.writerow((f"{current - start:.6f}", f"{cpu:.6f}"))
                output.flush()
                previous, previous_cpu = current, current_cpu
    except (OSError, ValueError, psutil.Error) as exc:
        parser.exit(2, f"CPU capture failed: {exc}\n")
    return 0


def report(manifest):
    config = json.loads(manifest.read_text(encoding="utf-8-sig"))
    conditions = config["conditions"]
    if any(conditions.get(k) in (None, "") for k in CONDITIONS):
        raise ValueError(f"conditions must specify {', '.join(CONDITIONS)}")
    video_mode(conditions)
    for key in ("width", "height", "fps", "bitrate_kbps"):
        count = number(conditions[key], key)
        if not count.is_integer() or count == 0:
            raise ValueError(f"{key} must be a positive integer")
    if number(conditions["refresh_hz"], "refresh_hz") == 0:
        raise ValueError("refresh_hz must be positive")
    variant = config["moonlight_client"]
    if variant not in ("qt", "android"):
        raise ValueError("moonlight_client must be qt or android")
    pairs = config["pairs"]
    if len(pairs) < 3:
        raise ValueError("at least three paired runs are required")
    used = set()
    runs = []
    previous_order = None
    for index, pair in enumerate(pairs, 1):
        order = pair["order"]
        if sorted(order) != sorted(CLIENTS) or order == previous_order:
            raise ValueError(f"pair {index}: alternate which client runs first")
        previous_order = order
        result = {"pair": index, "order": order}
        for name in order:
            spec = pair[name]
            seconds = number(spec["seconds"], "seconds")
            if seconds < 299:
                raise ValueError(f"pair {index}/{name}: need at least 299 measured seconds after warm-up")
            files = {}
            for key in ("log", "external_csv"):
                if spec.get(key):
                    path = (manifest.parent / spec[key]).resolve(strict=True)
                    if path in used:
                        raise ValueError(f"input reused across runs: {path}")
                    used.add(path)
                    files[key] = path
            log = files["log"].read_text(encoding="utf-8-sig", errors="replace") if "log" in files else ""
            if name == "rustylight":
                stages, warnings = rust_stats(log, seconds, conditions)
            else:
                stages, warnings = moonlight_stats(log, variant)
                if variant == "qt" and not check_negotiated_mode(log, conditions):
                    warnings.append("Moonlight log lacks a negotiated video format")
            measurements = external(files["external_csv"], seconds) if "external_csv" in files else {}
            if measurements and not config.get("external_source"):
                raise ValueError("specify external_source with tool, metric and configuration for both clients")
            result[name] = {"seconds": seconds, "client_stages": stages, "external": measurements,
                            "notes": warnings}
        if abs(result["rustylight"]["seconds"] - result["moonlight"]["seconds"]) > 5:
            raise ValueError(f"pair {index}: measured interval durations differ by more than five seconds")
        runs.append(result)
    paired = {}
    for key in ("cpu_pct", "displayed_fps"):
        if all(key in run[name]["external"] for run in runs for name in CLIENTS):
            values = {name: [run[name]["external"][key] for run in runs] for name in CLIENTS}
            deltas = [a-b for a, b in zip(values["rustylight"], values["moonlight"])]
            paired[key] = {name: distribution(v) for name, v in values.items()}
            paired[key]["rustylight_minus_moonlight"] = distribution(deltas)
    stages = {}
    for name in CLIENTS:
        common = set.intersection(*(set(run[name]["client_stages"]) for run in runs))
        stages[name] = {k: distribution([run[name]["client_stages"][k] for run in runs])
                        for k in sorted(common - {"elapsed_s"})}
    return {"conditions": conditions, "external_source": config.get("external_source"),
            "pairs": runs, "stage_statistics_by_client": stages, "paired_external_metrics": paired,
            "status": "paired_external_measurements" if paired else "no_shared_external_measurement"}


def main():
    if sys.argv[1:2] == ["capture-cpu"]:
        return capture_cpu(sys.argv[2:])
    if sys.argv[1:] == ["template"]:
        pairs = []
        for i in range(1, 4):
            pair = {"order": CLIENTS if i % 2 else CLIENTS[::-1]}
            for name in CLIENTS:
                pair[name] = {"seconds": 300, "log": f"{i}-{name}.log",
                              "external_csv": f"{i}-{name}.csv"}
            pairs.append(pair)
        json.dump({"conditions": {**dict.fromkeys(CONDITIONS, ""), "hdr": False, "chroma_444": False}, "moonlight_client": "qt",
                   "external_source": "", "pairs": pairs}, sys.stdout, indent=2)
        print()
        return 0
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    args = parser.parse_args()
    try:
        result = report(args.manifest)
    except (OSError, ValueError, KeyError, TypeError) as exc:
        parser.exit(2, f"comparison failed: {exc}\n")
    json.dump(result, sys.stdout, ensure_ascii=False, indent=2, allow_nan=False)
    print()
    return 0


if __name__ == "__main__":
    sys.exit(main())
