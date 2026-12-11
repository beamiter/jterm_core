#!/usr/bin/env python3
"""Capture actual jq colored pretty JSON bytes from a private PTY."""
import argparse
import errno
import hashlib
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import termios
import time
import fcntl


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--jq', type=Path, default=Path('/usr/bin/jq'))
    parser.add_argument('--records', type=int, default=256)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    records = []
    for index in range(args.records):
        records.append({'id': index, 'active': index % 3 != 0, 'error': None,
                        'module': ['倉庫', 'Δοκιμή', 'café', 'e\u0301🙂'][index % 4],
                        'path': f'src/worker_{index % 17:02d}/stage_{index:04d}.rs',
                        'message': ('worker wrote record safely ' * (5 if index % 17 == 0 else 1)) + f'界🙂 e\u0301 {index:04d}',
                        'stats': {'bytes': index * 104729, 'ratio': round((index % 19) / 19, 6),
                                  'queue': [index % 7, index % 11, index % 13]},
                        'tags': ['build', 'test', '开发', f'phase-{index % 5}']})
    source = args.output / 'input.json'
    source.write_text(json.dumps({'schema': 'telemetry-v1', 'events': records}, ensure_ascii=False) + '\n')
    command = [str(args.jq.resolve()), '--color-output', '--sort-keys', '.', str(source.resolve())]
    version = subprocess.check_output([str(args.jq), '--version'], text=True).strip()
    child, master = pty.fork()
    if child == 0:
        fcntl.ioctl(1, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
        environment = os.environ.copy()
        environment.update(TERM='xterm-256color', LANG='C.UTF-8', LC_ALL='C.UTF-8')
        environment.pop('JQ_COLORS', None)
        os.execve(command[0], command, environment)
    data = bytearray()
    deadline = time.monotonic() + 30
    status = None
    try:
        while True:
            if time.monotonic() >= deadline:
                raise TimeoutError('jq capture exceeded30seconds')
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
            raise RuntimeError(f'jq child exit status {status}')
    finally:
        os.close(master)
        if status is None:
            os.kill(child, signal.SIGKILL)
            os.waitpid(child, 0)
        (args.output / 'jq-output.bin').write_bytes(data)
    receipt = {'command': command, 'jq_version': version,
               'jq_sha256': hashlib.sha256(args.jq.read_bytes()).hexdigest(),
               'input_sha256': hashlib.sha256(source.read_bytes()).hexdigest(),
               'output_sha256': hashlib.sha256(data).hexdigest(), 'bytes': len(data),
               'records': args.records, 'exit_status': status,
               'terminal': {'rows': 40, 'columns': 120, 'TERM': 'xterm-256color', 'locale': 'C.UTF-8',
                            'JQ_COLORS': 'unset', 'line_discipline': 'normal PTY ONLCR; no byte rewriting'}}
    (args.output / 'capture.json').write_text(json.dumps(receipt, indent=2) + '\n')
    print(json.dumps({'version': version, 'bytes': len(data), 'sha256': receipt['output_sha256']}))


if __name__ == '__main__':
    main()
