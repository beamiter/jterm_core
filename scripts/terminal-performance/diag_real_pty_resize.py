"""Local synthetic PTY transcript; not a measurement of GUI latency."""
from __future__ import annotations

import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pty
import select
import shutil
import signal
import struct
import subprocess
import sys
import termios
import time

def set_size(fd, cols):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, cols, 0, 0))
    assert struct.unpack("HHHH", fcntl.ioctl(fd, termios.TIOCGWINSZ, bytes(8)))[:2] == (40, cols)

def capture(fd, duration):
    data = bytearray()
    limit = time.monotonic() + duration
    while (remaining := limit - time.monotonic()) > 0:
        readable, _, _ = select.select([fd], [], [], remaining)
        if not readable:
            break
        try:
            block = os.read(fd, 65536)
        except OSError as exc:
            if exc.errno == errno.EIO:
                break
            raise
        if not block:
            break
        data.extend(block)
        assert len(data) < 512 * 1024
    return bytes(data)

def one(out, name, argv, witness, typed=None):
    home = out / name
    home.mkdir()
    env = dict(PATH="/usr/bin:/bin", HOME=str(home), INPUTRC="/dev/null",
               LANG="C.UTF-8", TERM="xterm-256color", PS1="resize-proof$ ",
               HISTFILE="/dev/null")
    pid, fd = pty.fork()
    if pid == 0:
        try:
            set_size(0, 120)
            os.chdir(home)
            os.execve(argv[0], argv, env)
        except BaseException as exc:
            print(exc, file=sys.stderr, flush=True)
            os._exit(126)
    try:
        startup = capture(fd, 1.1)
        assert witness in startup, (name, startup[-1000:])
        if typed is not None:
            os.write(fd, typed)
            echo = capture(fd, .6)
            assert typed in echo, (name,echo)
        else:
            echo = b""
        phases = []
        for phase, width in [("narrow",80),("restore",120)]:
            set_size(fd, width)
            payload = capture(fd, 1.0)
            (out / (name + "-" + phase + ".bin")).write_bytes(payload)
            phases.append(dict(phase=phase, width=width, output_bytes=len(payload),
                               ansi=payload.count(bytes([27])),
                               witness=witness in payload,
                               sha256=hashlib.sha256(payload).hexdigest()))
        assert os.waitpid(pid, os.WNOHANG) == (0,0), (name,"child ended during probe")
        receipt = dict(case=name,startup_bytes=len(startup),echo_bytes=len(echo),resizes=phases)
        print(json.dumps(receipt),flush=True)
        return receipt
    finally:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        try:
            os.waitpid(pid, 0)
        except ChildProcessError:
            pass
        os.close(fd)

out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=False)
bash, vim = [shutil.which(name) for name in ("bash","vim")]
assert bash and vim
print(subprocess.check_output([bash,"--version"],text=True).splitlines()[0],flush=True)
print(subprocess.check_output([vim,"--version"],text=True).splitlines()[0],flush=True)
p = out / "fixture.txt"
p.write_text("resize-proof-vim-marker\n" + "".join(str(i) + " " + "ab" * 54 + "\n" for i in range(1,60)))
results = [
    one(out,"bash-idle",[bash,"--noprofile","--norc","-i"],b"resize-proof$ "),
    one(out,"bash-partial",[bash,"--noprofile","--norc","-i"],b"resize-proof$ ",b"unique_partial_text"),
    one(out,"vim",[vim,"-Nu","NONE","-i","NONE","-n","--noplugin",str(p)],b"resize-proof-vim-marker"),
]
assert all(x["output_bytes"] > 0 and x["ansi"] > 0 for x in results[-1]["resizes"])
(out / "receipt.json").write_text(json.dumps(results,indent=2))
