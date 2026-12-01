#!/usr/bin/env python3
"""Emit a public, lossless rate-controlled E04 workload in a terminal pane."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import select
import sys
import tempfile
import time


UNITS = {
    'ascii': b'public-flood 0123456789 abcdefghijklmnopqrstuvwxyz\r\n',
    'sgr': b'\x1b[1;31mpublic\x1b[0m \x1b[38;5;33mflood\x1b[0m 0123456789\r\n',
    'unicode': 'public-flood 中文 e\u0301 👩\u200d💻 🇨🇳 🙂\r\n'.encode(),
}


def emit(fd, workload, bytes_per_second, seconds):
    unit = UNITS[workload]
    payload = unit * max(1, 4096 // len(unit))
    started = time.monotonic_ns()
    deadline = started + round(seconds * 1e9)
    written = 0
    calls = 0
    blocked_ns = 0
    pending = memoryview(b'')
    old_blocking = os.get_blocking(fd)
    status = 'completed'
    try:
        os.set_blocking(fd, False)
        while time.monotonic_ns() < deadline or pending:
            now = time.monotonic_ns()
            if not pending:
                if now >= deadline:
                    break
                if bytes_per_second:
                    due = started + round(written / bytes_per_second * 1e9)
                    if now < due:
                        time.sleep(min((due - now) / 1e9, max(0, (deadline - now) / 1e9)))
                        continue
                pending = memoryview(payload)
            before = time.monotonic_ns()
            _, writable, _ = select.select([], [fd], [], .1)
            blocked_ns += time.monotonic_ns() - before
            if not writable:
                continue
            try:
                count = os.write(fd, pending)
            except BlockingIOError:
                continue
            if count <= 0:
                raise RuntimeError('output made no progress')
            written += count
            calls += 1
            pending = pending[count:]
    except KeyboardInterrupt:
        status = 'interrupted'
    finally:
        os.set_blocking(fd, old_blocking)
    finished = time.monotonic_ns()
    boot = Path('/proc/sys/kernel/random/boot_id')
    clock = dict(boot_id=boot.read_text().strip() if boot.exists() else None,
                 implementation=time.get_clock_info('monotonic').implementation)
    return dict(schema='jterm-public-flood/1', status=status, workload=workload,
                corpus_unit_sha256=hashlib.sha256(unit).hexdigest(),
                clock_scope='same-process CLOCK_MONOTONIC',
                requested_bytes_per_second=bytes_per_second,
                requested_duration_ns=round(seconds * 1e9),
                started_monotonic_ns=started, finished_monotonic_ns=finished,
                clock_identity=clock, elapsed_ns=finished - started,
                bytes_written=written, write_calls=calls,
                output_readiness_wait_ns=blocked_ns,
                interrupted_record_remaining_bytes=len(pending),
                scope='fixture output acceptance by PTY or pipe; downstream parsing requires separate accounting')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--workload', choices=UNITS, required=True)
    parser.add_argument('--bytes-per-second', type=int, default=0, help='0 emits at available output capacity')
    parser.add_argument('--seconds', type=float, default=60)
    parser.add_argument('--report', type=Path, required=True, help='new report file outside terminal output')
    args = parser.parse_args()
    if args.bytes_per_second < 0 or not 0 < args.seconds <= 86400:
        parser.error('rate must be nonnegative and seconds must be (0,86400]')
    if args.report.exists() or args.report.is_symlink():
        parser.error('the report path already exists')
    pending = None
    try:
        with tempfile.NamedTemporaryFile(mode='w', dir=args.report.parent,
                                         prefix=f'.{args.report.name}.', delete=False) as output:
            pending = Path(output.name)
            try:
                report = emit(sys.stdout.fileno(), args.workload, args.bytes_per_second, args.seconds)
            except (Exception, KeyboardInterrupt) as error:
                report = dict(schema='jterm-public-flood/1', status='failed', error=f'{type(error).__name__}: {error}')
            json.dump(report, output, indent=2)
            output.write('\n')
            output.flush()
            os.fsync(output.fileno())
        # A same-directory hard link publishes the closed report atomically and
        # preserves another writer's result if the destination appeared meanwhile.
        os.link(pending, args.report)
    finally:
        if pending is not None:
            pending.unlink(missing_ok=True)
    return int(report['status'] == 'failed')


if __name__ == '__main__':
    sys.exit(main())
