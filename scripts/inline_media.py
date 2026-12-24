#!/usr/bin/env python3
"""Display an image, short video or audio waveform on an OSC 1337 terminal."""
import argparse
import base64
from pathlib import Path
import sys

MAX_FILE = 4 * 1024 * 1024


def packet(data, width=None, height=None, stretch=False):
    if not 0 < len(data) <= MAX_FILE:
        raise ValueError("expected a nonempty file no larger than 4 MiB")
    fields = [b"inline=1", b"size=%d" % len(data)]
    for name, value in ((b"width", width), (b"height", height)):
        if value is not None:
            if not 1 <= value <= 65535:
                raise ValueError("cell dimensions must be between 1 and 65535")
            fields.append(b"%s=%d" % (name, value))
    if stretch:
        fields.append(b"preserveAspectRatio=0")
    return b"\x1b]1337;File=" + b";".join(fields) + b":" + base64.b64encode(data) + b"\x07"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("file", type=Path)
    parser.add_argument("--width", type=int, help="bounding box columns")
    parser.add_argument("--height", type=int, help="bounding box rows")
    parser.add_argument("--stretch", action="store_true", help="fill the box exactly")
    args = parser.parse_args()
    try:
        with args.file.open("rb") as source:
            data = source.read(MAX_FILE + 1)
        output = packet(data, args.width, args.height, args.stretch)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    sys.stdout.buffer.write(output + b"\r\n")


if __name__ == "__main__":
    main()
