#!/usr/bin/env python3
"""Capture actual rg context output from archived Cargo manifest inputs."""
import argparse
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
import termios
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--inputs', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--rg', type=Path, default=Path(shutil.which('rg')))
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    binary = args.rg.resolve()
    command = [str(binary), '--color=always', '--line-number', '--no-heading', '--context', '1',
               'name|version', 'Cargo.toml', 'Cargo.lock']
    child, master = pty.fork()
    if child == 0:
        os.chdir(args.inputs)
        fcntl.ioctl(1, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
        env = os.environ.copy()
        env.update(TERM='xterm-256color', LC_ALL='C.UTF-8')
        env.pop('RIPGREP_CONFIG_PATH', None)
        os.execve(str(binary), command, env)
    data = bytearray()
    status = None
    deadline = time.monotonic() + 30
    try:
        while True:
            if time.monotonic() >= deadline:
                raise TimeoutError('rg capture deadline')
            if not select.select([master], [], [], 1)[0]:
                continue
            try:
                chunk = os.read(master, 65536)
            except OSError as error:
                if error.errno == errno.EIO:
                    break
                raise
            if not chunk:
                break
            data.extend(chunk)
        _, status = os.waitpid(child, 0)
        if status != 0:
            raise RuntimeError(f'rg exit status {status}')
    finally:
        os.close(master)
        if status is None:
            os.kill(child, signal.SIGKILL)
            os.waitpid(child, 0)
        (args.output / 'rg-output.bin').write_bytes(data)
    receipt = {'command': command, 'version': subprocess.check_output([str(binary), '--version'], text=True),
               'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(), 'bytes': len(data),
               'output_sha256': hashlib.sha256(data).hexdigest(), 'exit_status': status,
               'inputs': {name: hashlib.sha256((args.inputs / name).read_bytes()).hexdigest()
                          for name in ('Cargo.toml', 'Cargo.lock')},
               'scope': 'normal PTY ONLCR, 120x40, C.UTF-8, config unset, no byte rewriting'}
    (args.output / 'capture.json').write_text(json.dumps(receipt, indent=2) + '\n')


if __name__ == '__main__':
    main()
