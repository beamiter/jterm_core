#!/usr/bin/env python3
r"""Recreate the two Adam7 APNG test fixtures and three peak RSS inputs.

Run from the repository root with Python 3 and its standard library.
    python3 docs/benchmarks/search-media-20261227/adam7.py /tmp/adam7
    cargo run --locked --release --manifest-path crates/jterm_media/Cargo.toml \
        --example apng_patch -- measure /tmp/adam7/adam7-rgba8-over.png
"""

import argparse
from pathlib import Path
from struct import pack
import zlib


# Each format occupies four bytes per pixel. Values are PNG depth and color type.
FORMATS = {"rgba8": (8, 6), "ga16": (16, 4)}
# First column, first row, column step, row step within the current frame.
PASSES = (
    (0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4),
    (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2),
)
SOURCE, OVER = 0, 1
KEEP, BACKGROUND, PREVIOUS = 0, 1, 2


def chunk(name, data):
    return pack(">I", len(data)) + name + data + pack(">I", zlib.crc32(name + data))


def compress_rows(rows):
    compressor = zlib.compressobj()
    data = bytearray()
    for x, y, dx, dy in PASSES:
        if x >= len(rows[0]):
            continue
        for row in rows[y::dy]:
            # Filter 0 precedes every nonempty pass row.
            data.extend(compressor.compress(b"\0" + b"".join(row[x::dx])))
    return bytes(data) + compressor.flush()


def write_apng(path, fmt, frames, plays):
    first = frames[0][-1]
    header = pack(">IIBBBBB", len(first[0]), len(first), *FORMATS[fmt], 0, 0, 1)
    png = bytearray(b"\x89PNG\r\n\x1a\n")
    png += chunk(b"IHDR", header)
    png += chunk(b"acTL", pack(">II", len(frames), plays))
    sequence = 0
    for x, y, dispose, blend, delay, rows in frames:
        control = pack(">IIIIIHHBB", sequence, len(rows[0]), len(rows), x, y,
                       *delay, dispose, blend)
        png += chunk(b"fcTL", control)
        sequence += 1
        data = compress_rows(rows)
        if sequence == 1:
            png += chunk(b"IDAT", data)
        else:
            png += chunk(b"fdAT", pack(">I", sequence) + data)
            sequence += 1
    path.write_bytes(png + chunk(b"IEND", b""))


def test_frames(fmt):
    # Mirror animation() and write_pixels() in crates/jterm_media/tests/apng.rs.
    patches = [
        (0, 0, 9, 5, KEEP, SOURCE),
        (1, 0, 4, 1, BACKGROUND, OVER),
        (0, 1, 5, 3, PREVIOUS, SOURCE),
        (3, 3, 6, 2, PREVIOUS, OVER),
        (2, 2, 1, 1, KEEP, OVER),
        (0, 0, 9, 5, BACKGROUND, SOURCE),
        (0, 0, 9, 5, KEEP, OVER),
        (0, 0, 9, 5, PREVIOUS, OVER),
        (5, 2, 3, 2, KEEP, OVER),
        (1, 0, 8, 5, KEEP, SOURCE),
        (2, 0, 7, 5, KEEP, OVER),
    ]
    channels = 4 if fmt == "rgba8" else 2
    frames = []
    for i, (x, y, width, height, dispose, blend) in enumerate(patches):
        pixels = []
        for j in range(width * height):
            samples = [((j * channels + c) * 83 + i * 11) % 256 for c in range(channels)]
            if blend == OVER and (width, height) == (9, 5):
                samples[-1] = (0, 1, 127, 254, 255)[j % 5]
            if fmt == "ga16":
                pixels.append(pack(">HH", *(max(0, v * 257 - 128) for v in samples)))
            else:
                pixels.append(bytes(samples))
        rows = [pixels[k:k + width] for k in range(0, len(pixels), width)]
        frames.append((x, y, dispose, blend, (i, 0 if i == 3 else 37), rows))
    return frames


def benchmark_frames(blend):
    # Match examples/apng_patch.rs. Share identical rows during generation.
    frames = []
    for i, size in enumerate((2048, 2044)):
        raw = bytes((31 * j + 7 * i) % 256 for j in range(size * 4))
        row = [raw[k:k + 4] for k in range(0, len(raw), 4)]
        frames.append((2 * i, 2 * i, BACKGROUND if i else KEEP,
                       blend if i else SOURCE, (1, 9), [row] * size))
    return frames


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("output", type=Path, help="Directory for all five APNG files")
    output = parser.parse_args().output
    output.mkdir(parents=True, exist_ok=True)
    for fmt in FORMATS:
        write_apng(output / f"adam7-{fmt}-patches.png", fmt, test_frames(fmt), 0)
        write_apng(output / f"adam7-{fmt}-over.png", fmt, benchmark_frames(OVER), 2)
    write_apng(output / "adam7-rgba8-source.png", "rgba8", benchmark_frames(SOURCE), 2)


if __name__ == "__main__":
    main()
