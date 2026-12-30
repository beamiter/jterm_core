#!/usr/bin/env python3
"""Compare two release actual_frame_replay binaries using the same six PTY captures."""
import argparse
import csv
import hashlib
import io
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[2] / 'docs' / 'benchmarks'
CAPTURES = {
    'cargo-tree': ('cargo-tree-pty-20261212/cargo-tree.bin', None),
    'git-styled': ('git-styled-history-20261211/application-capture.zip', 'git-output.bin'),
    'git-worddiff': ('git-worddiff-20261212/git-output.bin', None),
    'jq': ('jq-pty-comparator-20261212/application-capture.zip', 'jq-output.bin'),
    'rg': ('ripgrep-palette-parity-20261212/context-capture.zip', 'rg-output.bin'),
    'vim': ('vim-tui-20261211/capture.zip', 'output.bin'),
}


def captures(tmp):
    for label, (source, member) in CAPTURES.items():
        path = tmp / (label + '.bin')
        if member is None:
            path.write_bytes((ROOT / source).read_bytes())
        else:
            with zipfile.ZipFile(ROOT / source) as archive:
                path.write_bytes(archive.read(member))
        yield path


def verified(command):
    sha = hashlib.sha256()
    size = 0
    with subprocess.Popen(command, stdout=subprocess.PIPE) as proc:
        for block in iter(lambda: proc.stdout.read(1024 * 1024), b''):
            size += len(block)
            sha.update(block)
    if proc.returncode:
        raise subprocess.CalledProcessError(proc.returncode, command)
    if not size:
        raise ValueError('empty replay witness')
    return sha.hexdigest()


def trial(command, packets):
    raw = subprocess.check_output(command, text=True)
    totals = [0] * 4
    rows = 0
    structure = hashlib.sha256()
    for row in csv.reader(io.StringIO(raw)):
        if len(row) != 8 or not all(x.isascii() and x.isdecimal() for x in row[1:]):
            raise ValueError('unexpected replay output')
        if rows >= len(packets) or (row[0], int(row[1])) != packets[rows]:
            raise ValueError('unexpected replay packet order')
        structure.update(json.dumps(row[:2] + row[6:]).encode())
        rows += 1
        for i, value in enumerate(row[2:6]):
            totals[i] += int(value)
    if not rows or rows != len(packets):
        raise ValueError('incomplete replay')
    return dict(packets=rows, structure=structure.hexdigest(), ns=totals,
                total_ms=sum(totals) / 1e6)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('before', type=Path)
    parser.add_argument('after', type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--pairs', type=int, default=10)
    parser.add_argument('--receiver', action='store_true')
    parser.add_argument('--case', action='append', metavar='CHUNK,ROWS,COLS')
    args = parser.parse_args()
    if args.pairs < 1:
        parser.error('need at least one pair')
    cases = args.case or ['4096,40,120', '1024,40,120', '4096,50,182']
    binaries = [args.before.resolve(), args.after.resolve()]
    report = dict(scope='headless feed, capture, delta, apply in ns; excludes rendering',
                  receiver=args.receiver, affinity=sorted(os.sched_getaffinity(0)),
                  binaries=[hashlib.sha256(p.read_bytes()).hexdigest() for p in binaries], cases=[])
    if args.output.exists():
        parser.error('output already exists')
    with tempfile.TemporaryDirectory() as tmp:
        paths = list(captures(Path(tmp)))
        report['inputs'] = {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in paths}
        for case in cases:
            dimensions = case.split(',')
            if len(dimensions) != 3 or not all(
                x.isascii() and x.isdecimal() and 0 < int(x) <= limit
                for x, limit in zip(dimensions, (65536, 128, 256))
            ):
                parser.error('expected positive CHUNK,ROWS,COLS up to 65536,128,256')
            chunk = int(dimensions[0])
            packets = [(p.name, i) for p in paths
                       for i in range((p.stat().st_size + chunk - 1) // chunk)]

            def command(i, mode):
                flags = ['--receiver'] if args.receiver else []
                return [binaries[i], *flags, mode, *dimensions, *paths]

            witnesses = [verified(command(i, 'verify')) for i in (0, 1)]
            if witnesses[0] != witnesses[1]:
                raise ValueError(f'frame or reply mismatch: {case} {witnesses}')
            runs = []
            for index in range(args.pairs + 1):
                order = [1, 0] if index % 2 else [0, 1]
                runs.append({str(i): trial(command(i, 'time'), packets) for i in order})
                if any(run['structure'] != runs[0]['0']['structure'] for run in runs[-1].values()):
                    raise ValueError('patches or retained bytes changed in timed run')
            times = [[run[str(i)]['total_ms'] for run in runs[1:]] for i in (0, 1)]
            summary = dict(case=case, witness=witnesses[0], median_ms=list(map(median, times)),
                           faster_pairs=sum(b < a for a, b in zip(*times)))
            print(summary, flush=True)
            report['cases'].append(dict(**summary, warmup=runs[0], pairs=runs[1:]))
    with args.output.open('x') as out:
        json.dump(report, out, indent=2)
        out.write('\n')


if __name__ == '__main__':
    main()
