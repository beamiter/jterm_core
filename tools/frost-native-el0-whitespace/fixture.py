#!/usr/bin/env python3
"""Synthetic erase/wrap TTY fixture; waits for external clipboard capture."""
import argparse
import json
import os
from pathlib import Path
import select
import termios
import time
import tty

def run(case, fragmentation, ready, release):
    fd = 0
    assert os.isatty(fd) and os.isatty(1)
    cols, rows = os.get_terminal_size(fd)
    assert 8 <= cols <= 250 and rows >= 4
    old = termios.tcgetattr(fd)
    csi = b"\x1b["
    background = lambda r,g,b: csi + f"48;2;{r};{g};{b}m".encode()
    reset = csi + b"0m"
    authored = b"A  B" if case != "el" else b"A"
    fill = b" " if case == "authored-only" else b"X"
    first = authored + fill * (cols - len(authored))
    column = len(authored) + 1
    erase = b"" if case == "authored-only" else csi + b"K"
    if case == "el-bce":
        erase = background(36,118,221) + erase + reset
    try:
        tty.setraw(fd, termios.TCSANOW)
        # Calibration colors on the first two selectable cells are independent
        # of the erased region; the resize/geometry assertions are separate.
        prefix = reset + csi+b"2J" + csi+b"H"
        painted = background(231,37,213) + first[:1] + reset + first[1:]
        tail = background(37,213,87) + b"I" + reset
        move_erase_report = csi+f"1;{column}H".encode() + erase + csi+b"6n"
        wire = prefix + painted + tail + move_erase_report
        if fragmentation == "byte":
            for b in wire:
                assert os.write(1, bytes([b])) == 1
                time.sleep(0.001)
        else:
            assert os.write(1, wire) == len(wire)
        reply = b""
        deadline=time.monotonic()+4
        while reply != csi+f"1;{column}R".encode():
            now=time.monotonic()
            if now>=deadline or len(reply)>=32 or not select.select([fd],[],[],deadline-now)[0]:
                raise RuntimeError(f"missing exact CPR: {reply.hex()}")
            reply+=os.read(fd,1)
        pending=ready.with_suffix(".tmp")
        pending.write_text(json.dumps({"case":case,"fragmentation":fragmentation,"cols":cols,"rows":rows,"cpr_hex":reply.hex(),"wire_hex":wire.hex()}))
        os.replace(pending,ready)
        deadline=time.monotonic()+25
        while not release.is_file():
            if time.monotonic()>=deadline:
                raise RuntimeError("observer did not release synthetic fixture")
            time.sleep(0.02)
    finally:
        termios.tcsetattr(fd, termios.TCSANOW, old)

if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--case",choices=("el","el-authored","el-bce","authored-only"),required=True)
    p.add_argument("--fragmentation",choices=("whole","byte"),required=True)
    p.add_argument("--ready",type=Path,required=True)
    p.add_argument("--release",type=Path,required=True)
    a=p.parse_args()
    run(a.case,a.fragmentation,a.ready,a.release)
