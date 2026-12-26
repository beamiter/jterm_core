#!/usr/bin/env python3
"""Check native-media-smoke picture IDs before and after the sender's lossy codec."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

from stream_media import encoder
from stream_probe import frame_number, make_fixture


def counters(path, count):
    # Keep two central rows for the 4:2:0 crop. Passthrough avoids creating
    # duplicate pictures when Matroska presentation times are rounded.
    data = subprocess.check_output([
        "ffmpeg", "-nostdin", "-loglevel", "error", "-threads", "2", "-i", str(path),
        "-map", "0:v:0", "-an", "-vf", "crop=320:2:0:90", "-pix_fmt", "rgb24",
        "-fps_mode", "passthrough", "-f", "rawvideo", "pipe:1",
    ])
    stride = 320 * 2 * 3
    if len(data) != count * stride:
        raise RuntimeError(f"{path.name}: expected {count} pictures, got {len(data) / stride}")
    numbers = []
    for start in range(0, len(data), stride):
        bits = [int.from_bytes(data[i:i + 3], "big") for i in range(start + 150, start + 840, 60)]
        numbers.append(frame_number(bits))
    return {
        "row_sha256": hashlib.sha256(data).hexdigest(),
        "count": count,
        "errors": [[i, n] for i, n in enumerate(numbers) if n != i],
        "absent": sorted(set(range(count)).difference(numbers)),
    }


def compare(report, samples, reference, codec, seconds):
    if (report["codec"], report["seconds"], report["video_width"], report["video_height"],
            report["fps"], report["cluster_ms"]) != (codec, seconds, 320, 180, 24, 100):
        raise ValueError("expected the matching 320x180 24 fps window trial with 100 ms clusters")
    observed = [n for n, _ in samples]
    if (not observed or not all(type(n) is int and 0 <= n < seconds * 24 for n in observed)
            or any(x >= y for x, y in zip(observed, observed[1:]))):
        raise ValueError("expected strictly increasing picture IDs in the fixture range")
    missing = set(range(seconds * 24)).difference(observed)
    # The calibration clip is encoded separately. Overlap is diagnostic
    # evidence only: never credit an unseen picture or change a pass/fail.
    return {
        "observed": len(observed),
        "missing": sorted(missing),
        "also_absent_in_reference": sorted(missing.intersection(reference["absent"])),
        "absent_only_in_window": sorted(missing.difference(reference["absent"])),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seconds", type=int, default=120)
    parser.add_argument("--av1", action="store_true")
    parser.add_argument("--require-exact", action="store_true",
                        help="Exit with status 1 after saving results if any reference ID changed")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("windows", nargs="*", type=Path, help="Folders with report.json and frames.json")
    args = parser.parse_args()
    if not 1 <= args.seconds <= 170:
        parser.error("the 12-bit counter supports 1 to 170 seconds")
    codec = "av1" if args.av1 else "h264"
    count = args.seconds * 24
    with tempfile.TemporaryDirectory() as tmp:
        path = make_fixture(Path(tmp), args.seconds)
        source = counters(path, count)
        output = Path(tmp) / "sender.mkv"
        # Keep the non-seekable live muxer and the normal audio, rate-control
        # and read-rate settings. No window or live media device is required.
        command = encoder(path, (320, 180), 24, True, args.av1)
        with output.open("wb") as file, subprocess.Popen(command, stdout=subprocess.PIPE) as child:
            shutil.copyfileobj(child.stdout, file)
            if child.wait():
                raise subprocess.CalledProcessError(child.returncode, command)
        reference = counters(output, count)

    windows = {}
    for folder in args.windows:
        report = json.loads((folder / "report.json").read_text())
        samples = json.loads((folder / "frames.json").read_text())["samples"]
        windows[str(folder)] = compare(report, samples, reference, codec, args.seconds)
    result = dict(codec=codec, seconds=args.seconds, source=source, encoded=reference, windows=windows)
    args.out.write_text(json.dumps(result, indent=2) + "\n")
    if args.require_exact and (source["errors"] or reference["errors"]):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
