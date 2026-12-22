"""Create length-framed access units for the native decoder check."""
import argparse
import struct
from fractions import Fraction

import av
import numpy as np


def encoder_for(width, height, fps, codec):
    name = {"h264": "libx264", "hevc": "libx265", "av1": "libsvtav1"}[codec]
    if codec == "av1" and name not in av.codecs_available:
        name = "libaom-av1"
    encoder = av.CodecContext.create(name, "w")
    encoder.width, encoder.height, encoder.pix_fmt = width, height, "yuv420p"
    encoder.time_base, encoder.framerate = Fraction(1, fps), Fraction(fps)
    encoder.thread_count = 2
    params = "scenecut=0:keyint=60:bframes=0:repeat-headers=1"
    if name == "libaom-av1":
        encoder.options = {"usage": "realtime", "cpu-used": "8", "lag-in-frames": "0"}
    elif codec == "av1":
        encoder.options = {"preset": "10", "svtav1-params": "lp=2:pred-struct=1:lookahead=0"}
    else:
        encoder.options = {
            "preset": "ultrafast",
            "tune": "zerolatency",
            **({"x265-params": params + ":pools=none:frame-threads=1:log-level=error"}
               if codec == "hevc" else {"x264-params": params}),
        }
    encoder.open()
    return encoder


def picture(width, height):
    image = np.zeros((height, width, 3), dtype=np.uint8)
    image[:, :, 1] = np.arange(width, dtype=np.uint16) % 256
    image[height // 2:, :, 2] = 96
    return image


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path")
    parser.add_argument("codec", choices=["h264", "hevc", "av1"])
    parser.add_argument("--mac-game", action="store_true", help="2560x1600 at 120 FPS")
    parser.add_argument("--reconfigure", action="store_true", help="change resolution at the middle IDR")
    args = parser.parse_args()
    if args.mac_game:
        width, height, fps = 2560, 1600, 120
    elif args.codec == "av1":
        width, height, fps = 640, 360, 60
    else:
        width, height, fps = 1920, 1080, 60
    count = 3 * fps
    encoder = encoder_for(width, height, fps, args.codec)
    image = picture(width, height)
    with open(args.path, "wb") as output:
        codec_id = {"h264": 0, "hevc": 1, "av1": 2}[args.codec]
        output.write(struct.pack("<4s5I", b"RLAV", width, height, fps, count, codec_id))
        written = 0

        def write_packets(packets):
            nonlocal written
            for packet in packets:
                unit = bytes(packet)
                if args.codec == "av1":
                    if not unit or unit[0] & 0x82 != 0x02:
                        raise ValueError("encoder did not produce low-overhead AV1 OBUs")
                elif not unit.startswith((b"\0\0\1", b"\0\0\0\1")):
                    raise ValueError("encoder did not produce Annex B")
                output.write(struct.pack("<I", len(unit)))
                output.write(unit)
                written += 1

        for i in range(count):
            if args.reconfigure and i == count // 2:
                write_packets(encoder.encode(None))
                width, height = 1280, 720
                encoder = encoder_for(width, height, fps, args.codec)
                image = picture(width, height)
            image[:, :, 0] = 32
            left = (i * 15) % (width - 80)
            image[:, left:left + 80, 0] = 224
            frame = av.VideoFrame.from_ndarray(image, format="rgb24").reformat(
                format="yuv420p", dst_colorspace="ITU709")
            frame.pts, frame.time_base = i, Fraction(1, fps)
            write_packets(encoder.encode(frame))
        write_packets(encoder.encode(None))
        if written != count:
            raise ValueError(f"expected {count} units, got {written}")


if __name__ == "__main__":
    main()
