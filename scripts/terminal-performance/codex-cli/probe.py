"""Runs inside each PTY. Child and controller use Linux CLOCK_MONOTONIC."""

import json
import os
import select
import socket
import sys
import termios
import tty
from time import monotonic_ns as now

root, codex, count, *cli_args = sys.argv[1:]
os.chdir(root + "/work")
sock = socket.socket(socket.AF_UNIX)
sock.connect(root + "/probe.sock")


def note(**kw):
    sock.sendall(json.dumps(kw).encode() + b"\n")


def wait():
    if sock.recv(1) != b"!":
        raise EOFError("controller disconnected")


def draw(index):
    # Five rows × 20 columns, red or green, RGB backgrounds.
    s = "\033[48;2;%sm" % ("24;204;64" if index % 2 else "206;24;48")
    s += "".join(f"\033[{i};12H" + " " * 20 for i in range(6, 11))
    os.write(1, (s + "\033[0m\033[H").encode())


saved = termios.tcgetattr(0)
tty.setraw(0)
note(ready_ns=now(), pid=os.getpid(), term=os.environ.get("TERM"))
wait()
os.write(1, b"\033[?1049h\033[?25l\033[2J")
draw(0)
note(red=True)
# Some UIs start a local PTY before their first visible canvas is ready.
while not select.select([sock], [], [], 0.50)[0]:
    draw(0)
wait()
draw(1)
note(green=True)
wait()
draw(0)
termios.tcflush(0, termios.TCIFLUSH)
note(grid=list(os.get_terminal_size(0)))
for i in range(int(count)):
    received = os.read(0, 1)
    ts = now()
    draw(i + 1)
    note(pty_ns=ts, key=received.hex())
wait()
os.write(1, b"\033[?25h\033[?1049l")
termios.tcsetattr(0, termios.TCSANOW, saved)
os.environ.update(
    SHELL="/bin/sh",
    CODEX_HOME=root + "/codex-home",
    NO_PROXY="127.0.0.1",
    no_proxy="127.0.0.1",
    GIT_ALLOW_PROTOCOL="file",
)
note(exec_ns=now(), cli_args=cli_args)
sock.close()
os.execl(codex, "codex", *cli_args)
