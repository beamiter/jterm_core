#!/usr/bin/env python3
"""Reproduce the paired Linux image, ingress and CLI measurements."""
import argparse
from collections import defaultdict
import os
from pathlib import Path
import random
import shutil
import statistics
from struct import pack
import subprocess
import sys
import tempfile
import zlib

from PIL import Image

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
BASE = "c9295f52"
SIDES = ("before", "after")


def chunk(tag, data):
    return pack(">I", len(data)) + tag + data + pack(">I", zlib.crc32(tag + data))


def png(path, width, height, color, depth, frames):
    channels = 1 if color == 0 else 4
    step = channels * depth // 8
    header = pack(">IIBBBBB", width, height, depth, color, 0, 0, 0)
    out = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
    if frames > 1:
        out += chunk(b"acTL", pack(">II", frames, 0))
    for frame in range(frames):
        seed = 253 if frames == 1 else frame
        line = bytes((seed * 39 + 17 * x + 37 * (x // step) + 79 * (x % step)) % 256
                     for x in range(step * width))
        if frames > 1:
            control = pack(">IIIIIHHBB", max(0, 2 * frame - 1), width, height,
                           0, 0, 1, 10, 0, int(color == 6))
            out += chunk(b"fcTL", control)
        encoder = zlib.compressobj(2)
        body = bytearray()
        for y in range(height):
            k = step * (y % width)
            row = bytearray(line[k:] + line[:k])
            if frames > 1 and color == 6:
                row[3::4] = b"\xff" * width
                if y == height - 1:
                    row[-1] = 99
            body += encoder.compress(b"\0" + row)
        body += encoder.flush()
        out += chunk(b"fdAT", pack(">I", 2 * frame) + body) if frame else chunk(b"IDAT", body)
    path.write_bytes(out + chunk(b"IEND", b""))


def fixtures(data):
    data.mkdir()
    pixels = bytes(v % 256 for y in range(1081) for x in range(1921)
                   for v in (x + y, 3 * x + 9 * y, (x // 8) ^ (y // 12)))
    photo = Image.frombytes("RGB", (1921, 1081), pixels)
    photo.save(data / "gradient.jpg", quality=91)
    photo.save(data / "progressive.jpg", quality=91, progressive=True)
    png(data / "wide.png", 4096, 2048, 6, 16, 1)
    png(data / "gray.apng", 512, 256, 0, 8, 32)
    png(data / "overlay.apng", 512, 256, 6, 8, 32)
    frames = []
    for n in range(32):
        pixels = bytes(((x // 9) ^ (y // 15) ^ (n * 27)) % 256
                       for y in range(256) for x in range(512))
        image = Image.frombytes("P", (512, 256), pixels)
        image.putpalette(bytes((i * 79 + 19) % 256 for i in range(768)))
        frames.append(image)
    frames[0].save(data / "solid.gif", append_images=frames[1:], save_all=True,
                   optimize=False, duration=50, loop=0)
    frames = [f.convert("RGB") for f in frames]
    frames[0].save(data / "solid.webp", append_images=frames[1:], save_all=True,
                   lossless=True, method=2, duration=50)
    subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-threads", "1",
                    "-filter_threads", "1", "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo",
                    "-t", "30", "-c:a", "flac", "-threads", "1", data / "silence-30.flac"],
                   check=True)


def build(tmp):
    media = Path("crates/jterm_media")
    target = Path(os.environ.get("CARGO_TARGET_DIR", tmp / "target")).resolve()
    archive = tmp / "source.tar"
    subprocess.run(["git", "archive", "-o", archive, BASE, "crates/jterm_engine",
                    media, "scripts/inline_media.py"], cwd=ROOT, check=True)
    subprocess.run(["tar", "-xf", archive], cwd=tmp, check=True)
    for side in SIDES:
        if side == "after":
            shutil.rmtree(tmp / media)
            shutil.copytree(ROOT / media, tmp / media, ignore=shutil.ignore_patterns("target"))
        shutil.copy(HERE / "profile.rs", tmp / media / "examples")
        subprocess.run(["cargo", "build", "--release", "--locked", "--target-dir", target,
                        "--features", "ffmpeg", "--example", "profile"], cwd=tmp / media, check=True)
        shutil.copy(target / "release/examples/profile", tmp / side)


def measure(tmp, cpu, trials):
    data = tmp / "data"
    jobs = [(f, 1 << 25) for f in sorted(data.iterdir())]
    jobs.append((data / "solid.webp", (1 << 24) - 1))
    payload = tmp / "payload"
    payload.write_bytes(bytes(range(256)) * 16384)
    senders = [[sys.executable, "-B", tree / "scripts/inline_media.py", payload,
                "--width", "24", "--height", "8", "--stretch"] for tree in (tmp, ROOT)]
    assert subprocess.check_output(senders[0]) == subprocess.check_output(senders[1])
    results = defaultdict(list)
    rng = random.Random(826)
    for trial in range(trials):
        rng.shuffle(jobs)
        for k, (path, arg) in enumerate(jobs + [("--lag", 7), ("--lag", 767)]):
            pair = []
            for side in (SIDES if (k + trial) % 2 else SIDES[::-1]):
                output = subprocess.check_output(["taskset", "-c", str(cpu), tmp / side,
                                                  path, str(arg)], text=True)
                cost, checksum, ns, kib = map(int, output.split(","))
                pair.append((cost, checksum))
                name = f"ring lag {arg}" if path == "--lag" else f"{path.name} cap {arg}"
                if ns:
                    results[name, "ns", side].append(ns)
                results[name, "KiB", side].append(kib)
            assert pair[0] == pair[1], (path, arg, pair)
            assert bool(pair[0][0]) == (arg != (1 << 24) - 1)
        for side in (SIDES if trial % 2 else SIDES[::-1]):
            command = ["/usr/bin/time", "-f", "%M", *senders[SIDES.index(side)]]
            peak = subprocess.run(command, stdout=subprocess.DEVNULL,
                                  stderr=subprocess.PIPE, check=True).stderr
            results["inline CLI", "KiB", side].append(int(peak))
    for key, values in sorted(results.items()):
        print(*key, statistics.median(values), min(values), max(values))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cpu", type=int, default=min(os.sched_getaffinity(0)))
    parser.add_argument("--trials", type=int, default=8)
    args = parser.parse_args()
    if args.cpu not in os.sched_getaffinity(0) or args.trials < 1:
        parser.error("select an available CPU and at least one trial")
    os.environ["JTERM_MEDIA_HWACCEL"] = "off"
    os.environ["JTERM_MEDIA_FFMPEG_DIR"] = str(Path(shutil.which("ffmpeg")).parent)
    with tempfile.TemporaryDirectory() as work:
        fixtures(Path(work) / "data")
        build(Path(work))
        measure(Path(work), args.cpu, args.trials)
