#!/usr/bin/env python3
"""Echo three known private Wayland keys to distinct VT background markers."""
import json
import os
from pathlib import Path
import sys
import termios
import time
import tty

MARKERS = {ord('a'): 0x13579B, ord('b'): 0x2468AC, ord('c'): 0x5AA5C3}
directory = Path(sys.argv[1])


def save(name, value):
    path = directory / name
    pending = path.with_suffix('.next')
    pending.write_text(json.dumps(value, indent=2) + '\n')
    pending.replace(path)


def paint_marker(marker):
    stream = '\x1b[?25l\x1b[0m\x1b[2J\x1b[H\x1b[48;2;255;0;255m  '
    for bit in range(24):
        shade = 250 if marker & (1 << bit) else 0
        stream += f'\x1b[48;2;{shade};{shade};{shade}m  '
    return (stream + '\x1b[48;2;255;0;255m  \x1b[0m').encode()


before = termios.tcgetattr(0)
try:
    tty.setcbreak(0)
    save('pty-owner.json', {'pid': os.getpid(), 'session': os.getsid(0), 'pgrp': os.getpgrp(),
                           'foreground_pgrp': os.tcgetpgrp(0), 'tty': os.ttyname(0)})
    observations = []
    for expected in MARKERS:
        observed, = os.read(0, 1)
        read_ns = time.monotonic_ns()
        if observed != expected:
            raise RuntimeError('unexpected key delivered to the controlled PTY')
        marker = MARKERS[observed]
        stream = paint_marker(marker)
        start = time.monotonic_ns()
        left = memoryview(stream)
        while left:
            left = left[os.write(1, left):]
        observations.append({'marker': marker, 'key': chr(observed), 'pty_read_ns': read_ns,
                             'before_write_ns': start, 'after_write_ns': time.monotonic_ns(),
                             'stream_hex': stream.hex()})
        save('vt-output.json', observations)
    save('finished.json', {'ns': time.monotonic_ns()})
    while os.read(0, 1):
        pass
finally:
    termios.tcsetattr(0, termios.TCSANOW, before)
