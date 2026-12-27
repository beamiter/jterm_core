#!/usr/bin/env python3
"""Display an image, short video or audio waveform on an OSC 1337 terminal."""
import argparse
import base64
from pathlib import Path
import sys

MAX_FILE = 4 * 1024 * 1024


def write_all(output, data):
    """Write a complete envelope even when the binary sink accepts short writes."""
    while data:
        try:
            written = output.write(data)
        except InterruptedError:
            continue
        if type(written) is not int or not 0 < written <= len(data):
            raise OSError("incomplete terminal write")
        if written == len(data):
            return
        data = memoryview(data)[written:]


def _header(size, width, height, stretch):
    if not 0 < size <= MAX_FILE:
        raise ValueError("expected a nonempty file no larger than 4 MiB")
    fields = [b"inline=1", b"size=%d" % size]
    for name, value in ((b"width", width), (b"height", height)):
        if value is not None:
            if type(value) is not int or not 1 <= value <= 65535:
                raise ValueError("cell dimensions must be between 1 and 65535")
            fields.append(b"%s=%d" % (name, value))
    if stretch:
        fields.append(b"preserveAspectRatio=0")
    return b"\x1b]1337;File=" + b";".join(fields) + b":"


def packet(data, width=None, height=None, stretch=False):
    source = memoryview(data).cast("B")
    return b"".join((_header(len(source), width, height, stretch), base64.b64encode(source), b"\x07"))


def write_file(output, data, width=None, height=None, stretch=False):
    """Write one complete OSC file and newline without a second file-sized buffer."""
    # Validate contiguity and count bytes before emitting any part of the OSC.
    source = memoryview(data).cast("B")
    write_all(output, _header(len(source), width, height, stretch))
    # Encode at most 64 KiB of output at a time. A multiple of three input
    # bytes ensures padding can appear only at the end of the OSC payload.
    block = 3 * 16384
    for start in range(0, len(source), block):
        write_all(output, base64.b64encode(source[start:start + block]))
    write_all(output, b"\x07\r\n")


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
        write_file(sys.stdout.buffer, data, args.width, args.height, args.stretch)
        sys.stdout.buffer.flush()
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
