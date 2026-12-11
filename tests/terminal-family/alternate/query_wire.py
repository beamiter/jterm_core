#!/usr/bin/env python3
"""Compare exact Hosted query replies with a fresh xterm398 per vector."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import select
import shutil
import subprocess
import sys
import time
import tty


CORPUS = Path(__file__).with_name("query-wire.json")
COLS, ROWS = 40, 10
FENCE_REQUEST = b"\x1b[?65001$p"
FENCE_REPLY = b"\x1b[?65001;0$y"


def read_wire(packet, output):
    with open("/dev/tty", "r+b", buffering=0) as terminal:
        fd = terminal.fileno()
        if os.get_terminal_size(fd) != (COLS, ROWS):
            raise RuntimeError("unexpected xterm PTY geometry")
        tty.setraw(fd)
        if os.write(fd, packet) != len(packet):
            raise RuntimeError("short write to xterm")
        reply = bytearray()
        end = time.monotonic() + 4
        while time.monotonic() < end and FENCE_REPLY not in reply:
            if not select.select([fd], [], [], max(0, end - time.monotonic()))[0]:
                break
            part = os.read(fd, 4096)
            if not part:
                break
            reply.extend(part)
    output.write_bytes(reply)


def xterm_replies(executable, packet, output):
    subprocess.run(
        [
            executable,
            "-geometry", f"{COLS}x{ROWS}",
            "-fa", "Monospace", "-u8", "-ti", "420",
            "-xrm", "*allowColorOps:true",
            "-xrm", "*boldColors:false",
            "-xrm", "*titeInhibit:false",
            "-e", sys.executable, str(Path(__file__).resolve()),
            "--capture", packet.hex(), str(output),
        ],
        check=True,
        env=dict(os.environ, LC_ALL="C.UTF-8"),
        timeout=10,
    )
    return output.read_bytes()


def engine_replies(executable, packet, chunk):
    feeds = [packet[i : i + chunk] for i in range(0, len(packet), chunk)]
    output = subprocess.check_output(
        [executable, str(ROWS), str(COLS), "--color-answers"],
        input="".join(f"F {part.hex()}\n" for part in feeds),
        text=True,
        timeout=10,
    ).splitlines()
    if len(output) != len(feeds) or any(not line.startswith("F ") for line in output):
        raise RuntimeError(f"incomplete engine trace: {output!r}")
    return b"".join(bytes.fromhex(line[2:]) for line in output)


def main():
    if len(sys.argv) == 4 and sys.argv[1] == "--capture":
        read_wire(bytes.fromhex(sys.argv[2]), Path(sys.argv[3]))
        return
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="new evidence directory")
    parser.add_argument("--engine", required=True, type=Path, help="Hosted pty_replay example")
    parser.add_argument("--xterm", default="xterm")
    args = parser.parse_args()
    xterm = shutil.which(args.xterm)
    if not xterm:
        parser.error("xterm executable missing")
    xterm = Path(xterm).resolve()
    version = subprocess.check_output([xterm, "-version"], text=True, timeout=4).strip()
    if version != "XTerm(398)":
        parser.error(f"XTerm(398) required, found {version!r}")

    engine = args.engine.resolve()
    output = args.output.resolve()
    output.mkdir()
    corpus = CORPUS.read_bytes()
    results = []
    for case in json.loads(corpus):
        packet = case["write"].encode() + FENCE_REQUEST
        expected = case["reply"].encode() + FENCE_REPLY
        xterm_wire = xterm_replies(xterm, packet, output / f"{case['id']}.bin")
        whole = engine_replies(engine, packet, len(packet))
        bytewise = engine_replies(engine, packet, 1)
        results.append({
            "id": case["id"],
            "input_hex": packet.hex(),
            "expected_hex": expected.hex(),
            "xterm_hex": xterm_wire.hex(),
            "engine_whole_hex": whole.hex(),
            "engine_bytewise_hex": bytewise.hex(),
            "passed": expected == xterm_wire == whole == bytewise,
        })
    report = {
        "schema_version": 1,
        "scope": "hosted-engine-query-wire",
        "geometry": {"columns": COLS, "rows": ROWS},
        "xterm_version": version,
        "xterm_sha256": hashlib.sha256(xterm.read_bytes()).hexdigest(),
        "engine_sha256": hashlib.sha256(engine.read_bytes()).hexdigest(),
        "harness_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "corpus_sha256": hashlib.sha256(corpus).hexdigest(),
        "cases": results,
    }
    (output / "comparison.json").write_text(json.dumps(report, indent=2) + "\n")
    failures = [case["id"] for case in results if not case["passed"]]
    if failures:
        raise SystemExit("query reply differences: " + ", ".join(failures))
    print(f"{len(results)} exact xterm398 query vectors passed with whole and bytewise engine feeds")


if __name__ == "__main__":
    main()
