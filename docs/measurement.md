# Comparing with Moonlight on one device

Prepare a separate measurement folder for each OS. Record the versions of both builds, the device, the display refresh rate, the host build, the network route, the resolution, codec, bitrate, frame rate and a repeatable scene. Warm up both clients with a separate session. Run three pairs of five-minute runs, alternating the order. For the common profile use H.264 1920×1080 at 60 Hz; for a gaming Mac, HEVC 2560×1600 at 120 Hz on a matching display. Each run needs its own log.

```shell
python scripts/compare-clients.py template > bench.json
```

Fill in the parameters in `conditions` and the actual length of each session in `pairs`. For a phone set `moonlight_client` to `android`, for the desktop client to `qt`. File paths are relative to the folder of `bench.json`.

For HEVC Main10 set `"codec": "HEVC", "hdr": true`. For 4:4:4 add `"chroma_444": true`. Without these fields SDR 4:2:0 applies. The report rejects a mismatch with the Moonlight Qt format and the Rustylight JSONL fields. If a log lacks data about the mode, the report adds a warning. The requested HDR in the Rustylight log describes the stream settings; the HDR state of the output is checked on the device.

## What to keep

- **Rustylight on Windows and Mac.** Turn on **Settings → Diagnostics → Save session metrics to a file** and save the settings. For an automatic five-minute run, start the client with `RUSTYLIGHT_STREAM_SECONDS=300`. After the session pick its `rustylight-*.jsonl` through **Open reports folder** and put the path in `log`. An old text log gives statistics with a warning about incomplete profile data. `video_received_fps` is measured at the player's input, `video_present_submissions_fps` counts submissions for presentation, and `video_presented_fps` is available when the platform has a presentation counter. `decode_and_submit_avg_ms` is the time of the decode call and of handing the frame to the platform API. `video_queue_avg_ms` measures how long an assembled frame waits in the queue before the application reads it.
- **Moonlight Qt.** Keep the log of one finished session with the `Global video stats` section. The English field names are read, including receive, decode and render FPS, network losses and average latencies. The Qt queue time has its own measurement boundaries.
- **Android.** Record the Rustylight lines of the current run with `adb logcat -T 1 -s RustylightStats:I`. `video_rendered_callback_fps` is based on MediaCodec notifications, and `decoder_drops` counts drops on the decoder side. Keep the Moonlight Android overlay data separately if it is available. Without a global summary in a comparable format the script leaves the figures for its internal stages empty.
- **CPU.** On Windows and Mac you can use `python scripts/compare-clients.py capture-cpu --pid <PID> --seconds 300 --out 1-rustylight.csv`. It needs Python with `psutil`. Pick the process of the active player. Start the capture together with the measured interval, and repeat the same way for Moonlight. The result is the share of the total computing power of all logical CPUs used by that process. When comparing on Android, take the same CPU metrics from a system trace of both apps and bring them to the same scale.
- **Actual presentation.** For a direct comparison use the same external tool for both clients on the device. The CSV needs `elapsed_s` and one or both of the columns `cpu_pct` and `displayed_frames`. Name the tool, its version, the selected process and the source of the presented-frame counter in `external_source`. Time starts at zero. CPU is the average over the elapsed interval; presented frames is a monotonic cumulative counter. For press-to-picture latency, film the input indicator and the display with one high-speed camera.

If a run has no external metric, remove its `external_csv` from the manifest. After collecting the data, run the report.

```shell
python scripts/compare-clients.py bench.json > comparison.json
```

`pairs` holds the duration and measurements of each run. `stage_statistics_by_client` gives the median and range of each client's internal figures of the same name. `paired_external_metrics` holds the paired difference `Rustylight − Moonlight` for identical external metrics. A negative CPU difference means Rustylight uses less; a positive FPS difference means more presented frames. Without a shared metric the report returns `no_shared_external_measurement`. Claiming a win needs a repeatable difference larger than the spread, checked against the frames the host sent.
