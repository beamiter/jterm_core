#!/usr/bin/env python3
"""Compare decoded frame readiness for identical pre-encoded H.264 frames.

Build with cargo build --manifest-path crates/jterm_media/Cargo.toml --locked
--features ffmpeg --example latency. Run with an idle CPU. Sender and UI time
are excluded. Each trial spawns a fresh application including codec processes.
Use --stream-only on macOS and Windows. The MP4 receiver requires Linux.
"""
import argparse
import json
import math
import os
from pathlib import Path
import platform
import shutil
import statistics
import struct
import subprocess
import tempfile

from inline_media import packet
from stream_media import MAGIC, CHUNK_SIZE

ROOT = Path(__file__).resolve().parents[1]
DEFAULT = ROOT / "crates/jterm_media/target/debug/examples" / (
    "latency.exe" if os.name == "nt" else "latency")


def fixtures(directory, *, include_file=True):
    mp4 = directory / "source.mp4"
    subprocess.run([
        "ffmpeg", "-v", "error", "-f", "lavfi", "-i",
        "color=red:s=320x180:r=24,drawbox=c=blue:t=fill:enable='gte(t,1)'",
        "-t", "2", "-threads", "1", "-c:v", "libx264", "-preset", "veryfast",
        "-tune", "zerolatency", "-g", "24", "-bf", "0", str(mp4)
    ], check=True)
    # Rewrap, never re-encode. This isolates the receiver cost of the two paths.
    body = subprocess.check_output([
        "ffmpeg", "-v", "error", "-i", str(mp4), "-c:v", "copy", "-an",
        "-cluster_time_limit", "40", "-live", "1", "-f", "matroska", "pipe:1"
    ])
    prefix = MAGIC + struct.pack(">Q", 1)
    parts = [struct.pack(">HHBB", 320, 180, 24, 0)]
    parts.extend(body[i:i + CHUNK_SIZE] for i in range(0, len(body), CHUNK_SIZE))
    parts.append(b"")
    stream = b"".join(packet(prefix + struct.pack(">I", seq) + data)
                      for seq, data in enumerate(parts))
    inputs = {"file": packet(mp4.read_bytes())} if include_file else {}
    inputs["stream"] = stream
    return inputs


def run(exe, data):
    env = dict(os.environ, JTERM_MEDIA_AUDIO="0", JTERM_MEDIA_HWACCEL="off")
    env.setdefault("JTERM_MEDIA_FFMPEG_DIR", str(Path(shutil.which("ffmpeg")).absolute().parent))
    record = json.loads(subprocess.check_output([exe], input=data, env=env, timeout=30))
    if record["frames"] != 48 or len(record["changes_ms"]) != 2:
        raise RuntimeError(f"expected 48 frames and one colour transition, got {record}")
    return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=DEFAULT)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--baseline", type=Path,
                      help="compare two streaming executables instead of file and stream")
    mode.add_argument("--stream-only", action="store_true",
                      help="measure one streaming executable without the Linux MP4 receiver")
    parser.add_argument("--runs", type=int, default=7)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be positive")
    exe = args.binary.resolve(strict=True)
    with tempfile.TemporaryDirectory() as tmp:
        inputs = fixtures(Path(tmp), include_file=not (args.stream_only or args.baseline))
    binaries = dict.fromkeys(inputs, exe)
    if args.baseline:
        inputs = dict(baseline=inputs["stream"], current=inputs["stream"])
        binaries = dict(baseline=args.baseline.resolve(strict=True), current=exe)
    trials = {name: [] for name in inputs}
    for i in range(args.runs + 1):
        order = reversed(inputs) if i % 2 else inputs
        for name in order:
            record = run(binaries[name], inputs[name])
            if i:
                trials[name].append(record)
    summary = {}
    for name, records in trials.items():
        summary[name] = {}
        for metric in ("first_us", "max_feed_us", "feed_us", "charged_bytes", "shown"):
            values = sorted(r[metric] for r in records)
            summary[name][metric] = {"median": statistics.median(values),
                                     "p95": values[math.ceil(len(values) * .95) - 1]}
    result = dict(platform=platform.platform(), runs=args.runs, warmup_rounds=1,
                  warmup_pairs=1 if len(inputs) == 2 else 0,
                  ffmpeg=subprocess.check_output(["ffmpeg", "-version"], text=True).splitlines()[0],
                  fixture="320x180 24fps 2s identical H264, no audio, prebuffered",
                  summary=summary, trials=trials)
    args.out.write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
