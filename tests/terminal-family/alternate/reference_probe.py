#!/usr/bin/env python3
"""Run inside a fresh real terminal. Write CPR results to a file, outside its PTY."""

import argparse
import json
import os
import re
import select
import termios
import time
import tty
from pathlib import Path

SUITES = ("modes", "slots", "reset")


def cases(suite):
    return json.loads(Path(__file__).with_name(suite + ".json").read_text())


CPR = re.compile(rb"\x1b\[(\d+);(\d+)R")


def query_position(fd, timeout=4.0):
    os.write(fd, b"\x1b[6n")
    data = bytearray()
    end = time.monotonic() + timeout
    while (
        time.monotonic() < end
        and select.select([fd], [], [], max(0, end - time.monotonic()))[0]
    ):
        part = os.read(fd, 128)
        if not part:
            break
        data.extend(part)
        match = CPR.search(data)
        if match:
            return [int(x) for x in match.groups()]
    raise RuntimeError(f"missing cursor reply, partial bytes {bytes(data)!r}")


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("output", type=Path)
    args.add_argument(
        "--xterm-print",
        type=Path,
        metavar="CAPTURE",
        help="emit one media copy per step; requires isolated xterm printer resources",
    )
    args.add_argument("--suite", choices=SUITES, default="modes")
    options = args.parse_args()
    results = []
    with open("/dev/tty", "r+b", buffering=0) as dev:
        fd = dev.fileno()
        cols, rows = os.get_terminal_size(fd)
        if (cols, rows) != (40, 10):
            raise SystemExit("reference fixtures require exactly 40 columns by 10 rows")
        saved = termios.tcgetattr(fd)
        try:
            tty.setraw(fd)
            for case in cases(options.suite):
                name, payload = case["id"], case["write"]
                os.write(fd, payload.encode("utf-8"))
                results.append({"name": name, "cpr": query_position(fd)})
                if options.xterm_print:
                    os.write(fd, b"\x1b[0i")
                    deadline = time.monotonic() + 4
                    while not (
                        options.xterm_print.exists()
                        and options.xterm_print.read_bytes().count(b"\x0c")
                        >= len(results)
                    ):
                        if time.monotonic() >= deadline:
                            raise RuntimeError(
                                f"awaiting xterm print checkpoint {name}"
                            )
                        time.sleep(0.01)
            # Make the preceding print request a processed part of the stream before exit.
            query_position(fd)
        finally:
            os.write(fd, b"\x1b[?1049l\x1b[0m\x1b[?25h")
            termios.tcsetattr(fd, termios.TCSANOW, saved)
    options.output.write_text(
        json.dumps({"size": [cols, rows], "steps": results}, indent=2) + "\n"
    )


if __name__ == "__main__":
    main()
