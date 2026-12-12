#!/usr/bin/env python3
"""Linux in-terminal PTY/parser roundtrip probe. NOT input-to-pixel latency."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import select
import statistics
import sys
import termios
import time
import tty

REPLY = re.compile(rb'\x1b\[[1-9][0-9]*;[1-9][0-9]*R')
WORKLOAD = (b'public-baseline 0123456789 abcdefghijklmnopqrstuvwxyz '
            b'\x1b[31mred\x1b[0m ' + '中文 é λ'.encode() + b'\r\n') * 512


def percentile(values, fraction):
    ordered = sorted(values)
    return ordered[math.ceil(len(ordered) * fraction) - 1]


def percentile95(values):
    return percentile(values, .95)


def process_identity(pid):
    stat = Path(f'/proc/{pid}/stat').read_text()
    # comm may contain spaces and parentheses; fields after last ')' start at 3.
    starttime = stat[stat.rfind(')') + 2:].split()[19]
    exe = Path(f'/proc/{pid}/exe')
    digest = hashlib.sha256()
    with exe.open('rb') as binary:
        for chunk in iter(lambda: binary.read(1024 * 1024), b''):
            digest.update(chunk)
    return dict(pid=pid, start_ticks=starttime,
                executable_sha256=digest.hexdigest())


def rss_kib(pid, identity):
    stat = Path(f'/proc/{pid}/stat').read_text()
    if stat[stat.rfind(')') + 2:].split()[19] != identity['start_ticks']:
        raise RuntimeError('host PID was reused')
    status = Path(f'/proc/{pid}/status').read_text()
    match = re.search(r'^VmRSS:\s+(\d+) kB$', status, re.M)
    if not match:
        raise RuntimeError('host RSS unavailable; no fabricated zero')
    return int(match[1])


def host_cpu_ticks(pid, identity):
    stat = Path(f'/proc/{pid}/stat').read_text()
    fields = stat[stat.rfind(')') + 2:].split()
    if fields[19] != identity['start_ticks']:
        raise RuntimeError('host PID was reused')
    return int(fields[11]) + int(fields[12])  # utime and stime


def proc_record(pid, proc=Path('/proc')):
    """Read identity and parent from stat; comm can contain spaces or ')'."""
    fields = (proc / str(pid) / 'stat').read_text().rsplit(')', 1)[1].split()
    return (int(fields[1]), fields[19])  # PPID, starttime


def process_tree_rss(pid, identity, proc=Path('/proc'), exclude_pid=None):
    """Conservative sampled descendant RSS, not atomic physical memory or peak.

    Membership and identities must agree before/after the RSS reads. Fail on
    observable churn rather than returning a successful partial measurement.
    Ephemeral children entirely between scans cannot be observed.
    """
    exclude_pid = os.getpid() if exclude_pid is None else exclude_pid
    if pid == exclude_pid:
        raise RuntimeError('process-tree host must not be the measurement process')

    def members():
        records = {}
        for path in proc.iterdir():
            if not path.name.isdecimal():
                continue
            if len(records) >= 65536:
                raise RuntimeError('process census exceeds safety limit')
            try:
                records[int(path.name)] = proc_record(int(path.name), proc)
            except (FileNotFoundError, ProcessLookupError):
                # A task can exit before open (ENOENT) or during read (ESRCH).
                # Identity checks on selected members below must still fail.
                continue
        if pid not in records or records[pid][1] != identity['start_ticks']:
            raise RuntimeError('host exited or PID was reused')
        children = {}
        for child, (parent, _) in records.items():
            children.setdefault(parent, []).append(child)
        selected = {}
        pending = [pid]
        while pending:
            child = pending.pop()
            if child == exclude_pid or child in selected:
                continue  # exclude this measuring process and its subtree only
            selected[child] = records[child]
            if len(selected) > 4096:
                raise RuntimeError('host process tree exceeds safety limit')
            pending.extend(children.get(child, ()))
        return selected

    before = members()
    samples = []
    for child, expected in sorted(before.items()):
        if proc_record(child, proc) != expected:
            raise RuntimeError('process tree changed before RSS read')
        status = (proc / str(child) / 'status').read_text()
        match = re.search(r'^VmRSS:\s+(\d+) kB$', status, re.M)
        if not match:
            raise RuntimeError('process tree RSS unavailable; no fabricated zero')
        if proc_record(child, proc) != expected:
            raise RuntimeError('process tree changed during RSS read')
        samples.append(dict(pid=child, parent_pid=expected[0],
                            start_ticks=expected[1], rss_kib=int(match[1])))
    if members() != before:
        raise RuntimeError('process tree membership changed during RSS census')
    return dict(total_rss_kib=sum(p['rss_kib'] for p in samples),
                processes=samples)


def exchange(fd, payload, timeout):
    """Bound all writes and reads by one deadline; reject extraneous input."""
    end = time.monotonic() + timeout
    remaining = memoryview(payload + b'\x1b[6n')
    reply = bytearray()
    while remaining or not REPLY.fullmatch(reply):
        left = end - time.monotonic()
        if left <= 0:
            raise TimeoutError('DSR barrier timed out (not a successful sample)')
        rd, wr, _ = select.select([fd], [fd] if remaining else [], [], left)
        if rd and remaining:
            raise RuntimeError('input or response arrived before query write completed')
        if wr:
            try:
                count = os.write(fd, remaining)
                remaining = remaining[count:]
            except BlockingIOError:
                pass
        if rd:
            try:
                data = os.read(fd, 256)
            except BlockingIOError:
                continue
            if not data:
                raise RuntimeError('terminal closed')
            reply.extend(data)
            if len(reply) > 64 or not b'\x1b['.startswith(reply[:2]):
                raise RuntimeError('unexpected input during isolated measurement')
    # One outstanding query at a time. No response is silently reused.
    if select.select([fd], [], [], 0)[0]:
        raise RuntimeError('extra input after DSR reply')


def measure(fd, pid, samples, timeout, rss_scope='single-process', *, binary_sha256=None):
    if rss_scope not in ('single-process', 'process-tree'):
        raise ValueError('invalid RSS scope')
    identity = process_identity(pid)
    if binary_sha256 is not None and identity['executable_sha256'] != binary_sha256:
        raise RuntimeError('host executable does not match the expected SHA-256')
    size = os.get_terminal_size(fd)
    old = termios.tcgetattr(fd)
    blocking = os.get_blocking(fd)
    raw = []
    try:
        tty.setraw(fd, when=termios.TCSANOW)
        os.set_blocking(fd, False)
        if select.select([fd], [], [], 0)[0]:
            raise RuntimeError('pending input; rerun without typing')
        exchange(fd, WORKLOAD, timeout)  # explicit excluded warm-up
        cpu_at_start = host_cpu_ticks(pid, identity)
        for i in range(samples):
            if os.get_terminal_size(fd) != size:
                raise RuntimeError('terminal resized during measurement')
            tree_before = process_tree_rss(pid, identity) if rss_scope == 'process-tree' else None
            before = tree_before['total_rss_kib'] if tree_before else rss_kib(pid, identity)
            started = time.perf_counter_ns()
            exchange(fd, WORKLOAD, timeout)
            elapsed = time.perf_counter_ns() - started
            if os.get_terminal_size(fd) != size:
                raise RuntimeError('terminal resized during measurement')
            tree_after = process_tree_rss(pid, identity) if rss_scope == 'process-tree' else None
            after = tree_after['total_rss_kib'] if tree_after else rss_kib(pid, identity)
            raw.append(dict(sample=i, bytes=len(WORKLOAD), elapsed_ns=elapsed,
                            rss_before_kib=before, rss_after_kib=after))
            if tree_before:
                raw[-1].update(tree_before=tree_before, tree_after=tree_after)
        cpu_delta = host_cpu_ticks(pid, identity) - cpu_at_start
        if cpu_delta < 0:
            raise RuntimeError('host CPU accounting moved backwards')
        if process_identity(pid) != identity:
            raise RuntimeError('host executable identity changed')
    finally:
        termios.tcsetattr(fd, termios.TCSANOW, old)
        os.set_blocking(fd, blocking)
    latencies = [s['elapsed_ns'] / 1e6 for s in raw]
    return dict(host=identity, rss_scope=rss_scope, columns=size.columns, rows=size.lines,
                workload_sha256=hashlib.sha256(WORKLOAD).hexdigest(), samples=raw,
                barrier_p95_ms=percentile95(latencies),
                barrier_p99_ms=percentile(latencies, .99),
                barrier_median_ms=statistics.median(latencies),
                host_cpu_ms=cpu_delta * 1000 / os.sysconf('SC_CLK_TCK'),
                throughput_mib_s=sum(s['bytes'] for s in raw) / (1024**2) /
                    (sum(s['elapsed_ns'] for s in raw) / 1e9),
                rss_sampled_max_kib=max(max(s['rss_before_kib'], s['rss_after_kib']) for s in raw))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--host', required=True, choices=['aether', 'ember', 'frost', 'forge', 'anvil'])
    parser.add_argument('--revision', help='full Git commit identifying a committed build')
    parser.add_argument('--binary-sha256', help='expected executable SHA-256, required if no revision is supplied')
    parser.add_argument('--host-pid', required=True, type=int)
    parser.add_argument('--rss-scope', choices=['single-process', 'process-tree'],
                        default='single-process')
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--samples', type=int, default=100)
    parser.add_argument('--timeout', type=float, default=10)
    args = parser.parse_args()
    if args.revision is None and args.binary_sha256 is None:
        parser.error('supply --revision or --binary-sha256')
    if args.revision is not None and not re.fullmatch('[0-9a-f]{40}', args.revision):
        parser.error('revision must be full 40-character commit SHA')
    if args.binary_sha256 is not None and not re.fullmatch('[0-9a-f]{64}', args.binary_sha256):
        parser.error('binary SHA-256 must be 64 lowercase hex characters')
    if not 20 <= args.samples <= 10000 or not 0 < args.timeout <= 120:
        parser.error('samples must be 20..10000; timeout must be (0,120]')
    # Never clobber an earlier report, even on a failed attempt.
    with args.output.open('x') as output:
        report = dict(schema=2, host_label=args.host, declared_revision=args.revision,
                      measurement_scope='native_pty_dsr_barrier',
                      clock_domain=dict(clock='perf_counter_ns',
                                        implementation=time.get_clock_info('perf_counter').implementation,
                                        scope='single measurement process on recorded boot'),
                      source_provenance=dict(declared_revision_verified=False,
                                             expected_executable_digest_supplied=args.binary_sha256 is not None),
                      utc=time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
                      kernel=platform.release(), machine=platform.machine(),
                      boot_id=Path('/proc/sys/kernel/random/boot_id').read_text().strip(),
                      load_before=list(os.getloadavg()), python=platform.python_version(),
                      script_sha256=hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                      scope='PTY/parser DSR barrier; no pixel or keyboard latency; sampled RSS',
                      rss_scope=args.rss_scope)
        if args.binary_sha256 is not None:
            report['expected_executable_sha256'] = args.binary_sha256
        try:
            with open('/dev/tty', 'rb+', buffering=0) as terminal:
                report.update(measure(terminal.fileno(), args.host_pid, args.samples, args.timeout,
                                      args.rss_scope, binary_sha256=args.binary_sha256))
            report['status'] = 'ok'
        except (Exception, KeyboardInterrupt) as error:
            report.update(status='failed', error=f'{type(error).__name__}: {error}')
        report['load_after'] = list(os.getloadavg())
        json.dump(report, output, indent=2)
        output.write('\n')
    return 0 if report['status'] == 'ok' else 1


if __name__ == '__main__':
    sys.exit(main())
