#!/usr/bin/env python3
"""Compare raw Unicode row/column projection through regular VT entry points."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import statistics
import subprocess
import tempfile

PREFIX = b'\x1b[0m\x1b[3J\x1b[2J\x1b[H'
VISIBLE_ROWS = 40


def workloads():
    bodies = {
        'ascii-control': 'regular terminal control 0123456789',
        'cjk': '界語漢字' * 12,
        'combining': 'e\u0301a\u0308n\u0303' * 12,
        'mixed-scripts': 'αλφάβητο سَلام देवनागरी 한글',
        'emoji-zwj': '👩\u200d💻🧑🏽\u200d🚒👨\u200d👩\u200d👧\u200d👦' * 3,
        'emoji-variation': '❤\ufe0e♥\ufe0f☀\ufe0f✈\ufe0f' * 8,
        'regional-flags': '🇨🇳🇺🇸🇯🇵' * 10,
        'bounded-emoji-cluster': '👩\u200d' * 6 + '🚒',
        'long-emoji-cluster': '👩\u200d' * 24 + '🚒',
    }
    result = {name + '-redraw': (PREFIX + ((body + '\r\n') * 39 + 'END\r').encode(), 0)
              for name, body in bodies.items()}
    for name in ['cjk', 'combining', 'emoji-zwj', 'bounded-emoji-cluster', 'long-emoji-cluster']:
        data = ''.join(f'row{row:03} {bodies[name]}\r\n' for row in range(57))
        result['retained-' + name] = (PREFIX + data.encode(), 1024)
    data = ''.join(f'row{row:04} 界語e\u0301🙂\r\n' for row in range(1100))
    result['bounded-retained-unicode'] = (PREFIX + data.encode(), 64)
    continuous = ''.join(f'row{row:04} 界語e\u0301🙂\r\n' for row in range(1100))
    result['matched-continuous-unicode'] = (continuous.encode(), {'jterm': 64, 'libvte': 104})
    for name in ['emoji-zwj', 'emoji-variation', 'bounded-emoji-cluster']:
        result['cursor-' + name] = (PREFIX + (bodies[name] + 'X').encode(), 0)
    result['split-utf8-wide-edge'] = (PREFIX + b' ' * (4095 - len(PREFIX)) + '界e\u0301🙂END\r'.encode(), 0)
    return result


def history_arguments(limit, profile):
    limits = dict(limit) if isinstance(limit, dict) else {'jterm': limit, 'libvte': limit}
    if profile == 'vte':
        # The VTE ring includes the live screen. Jterm budgets saved rows only.
        limits['jterm'] = max(0, limits['libvte'] - VISIBLE_ROWS)
    return limits


def parse(data, *, columns=120, height=VISIBLE_ROWS):
    meta = None
    rows = {}
    heads = []
    extra = {}
    for line in data.splitlines():
        if line.startswith('M '):
            fields = line.split()
            if len(fields) != 8:
                raise ValueError('invalid metadata field count')
            values = [int(value) for value in fields[3:]]
            meta = {'elapsed_ns': int(fields[1]), 'cpu_ns': None if fields[2] == 'NA' else int(fields[2]),
                    'cursor': values[:2], 'history_rows': values[2], 'columns': values[3], 'rows': values[4]}
        elif line.startswith('R '):
            _, number, encoded = line.split(' ', 2)
            if int(number) in rows:
                raise ValueError('duplicate row projection')
            rows[int(number)] = bytes.fromhex(encoded).decode('utf-8')
        elif line.startswith('H '):
            _, row, column, encoded = line.split(' ', 3)
            heads.append([int(row), int(column), bytes.fromhex(encoded).decode('utf-8')])
        elif line.startswith('A '):
            _, position, identity = line.split()
            extra.setdefault('transcript', []).append([int(position), int(identity)])
        elif line.startswith('B '):
            extra['absolute_history_bounds'] = [int(value) for value in line.split()[1:]]
        elif line.startswith('Q '):
            extra['cursor_report_hex'] = line.split()[1]
        elif line.startswith('V '):
            extra.setdefault('decorated_blank_styles', []).append([int(value) for value in line.split()[1:]])
        elif line.startswith('K '):
            extra.setdefault('background_columns', []).append([int(value) for value in line.split()[1:]])
        elif line.startswith('T '):
            extra.setdefault('nonblank_styles', []).append([int(value) for value in line.split()[1:]])
        elif line.startswith('G '):
            extra['grapheme_mode'] = int(line.split()[1])
        elif line.startswith('S '):
            extra['screen'] = int(line.split()[1])
        elif line.startswith('U '):
            extra['unsupported_count'] = int(line.split()[1])
        elif line.startswith('P '):
            extra['pending_wrap'] = int(line.split()[1])
        else:
            raise ValueError(f'unknown peer record {line[:80]}')
    if not meta or meta['elapsed_ns'] <= 0 or (meta['columns'], meta['rows']) != (columns, height):
        raise ValueError('missing timing or requested grid')
    count = meta['history_rows'] + meta['rows']
    if sorted(rows) != list(range(count)):
        raise ValueError('incomplete physical row projection')
    if any(not 0 <= row < count or not 0 <= col < columns for row, col, _ in heads):
        raise ValueError('column observation outside retained/live window')
    if 'transcript' in extra:
        positions, identities = zip(*extra['transcript'])
        if (positions != tuple(range(positions[0], positions[0] + count)) or
                len(set(identities)) != count or min(identities) <= 0):
            raise ValueError('missing, repeated or invalid transcript row')
    state = {key: meta[key] for key in ['cursor', 'history_rows', 'columns', 'rows']}
    state.update(row_text=[rows[index] for index in range(count)], nonblank_column_heads=heads)
    return meta, state, extra


def comparison(left, right):
    flags = {key + '_equal': left[key] == right[key]
             for key in ['cursor', 'history_rows', 'row_text', 'nonblank_column_heads']}
    flags['fully_equal'] = all(flags.values())
    for key in ['row_text', 'nonblank_column_heads']:
        if left[key] != right[key]:
            size = max(len(left[key]), len(right[key]))
            for index in range(size):
                a = left[key][index] if index < len(left[key]) else None
                b = right[key][index] if index < len(right[key]) else None
                if a != b:
                    flags['first_' + key + '_difference'] = {'index': index, 'jterm': a, 'libvte': b}
                    break
    return flags


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--jterm', type=Path, required=True)
    parser.add_argument('--libvte', type=Path, required=True)
    parser.add_argument('--profile', choices=('default', 'vte'), default='default',
                        help='default keeps grapheme clustering and the original limits. '
                             'vte enables Jterm VTE compatibility and matches saved-row budgets')
    parser.add_argument('--cpu', type=int, required=True)
    parser.add_argument('--trials', type=int, default=7)
    parser.add_argument('--mib', type=int, default=4)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    if args.cpu not in os.sched_getaffinity(0) or args.trials < 1 or args.mib < 1:
        parser.error('available CPU and positive trials/MiB required')
    os.sched_setaffinity(0, {args.cpu})
    binaries = {'jterm': args.jterm.resolve(), 'libvte': args.libvte.resolve()}
    report = {'schema': 'libvte-unicode-component/v1', 'status': 'failed',
              'profile': args.profile,
              'history_limit_policy': (f'jterm = max(0, libvte - {VISIBLE_ROWS} visible rows)'
                                       if args.profile == 'vte' else 'original workload arguments'),
              'scope': 'regular jterm feed and realized VTE widget feed through ordered OSC completion; public UTF8 rows, nonblank logical-column selections and history bounds',
              'limits': 'Styles, rendered pixels, soft-wrap provenance and VTE private width/pending-wrap fields are unverified. Row text trims trailing ASCII spaces. Nonblank column selections expose glyph placement rather than raw cell attributes.',
              'cpu': args.cpu, 'cpu_affinity': sorted(os.sched_getaffinity(0)),
              'system': platform.platform(), 'trials': args.trials, 'requested_mib': args.mib,
              'binary_sha256': {key: hashlib.sha256(path.read_bytes()).hexdigest() for key, path in binaries.items()},
              'workloads': {}}
    with args.output.open('x') as output:
        try:
            with tempfile.TemporaryDirectory(prefix='libvte-unicode-') as temporary:
                for name, (payload, limit) in workloads().items():
                    path = Path(temporary) / name
                    path.write_bytes(payload)
                    state_only = name.startswith('cursor-')
                    repeats = 1 if state_only else math.ceil(args.mib * 1048576 / len(payload))
                    limits = history_arguments(limit, args.profile)
                    entry = report['workloads'][name] = {'payload_hex': payload.hex(),
                        'payload_sha256': hashlib.sha256(payload).hexdigest(),
                        'payload_bytes': len(payload), 'repeats': repeats,
                        'measured_bytes': len(payload) * repeats, 'history_limit_arguments': limits,
                        'state_only': state_only,
                        'samples': [], 'states': {}, 'negative_receipts': {}, 'projection_extra': {}}
                    order = list(binaries)
                    for trial in range(args.trials):
                        for engine in order:
                            if engine in entry['negative_receipts']:
                                continue
                            command = [str(binaries[engine]), str(path), str(repeats), str(limits[engine])]
                            if engine == 'jterm' and args.profile == 'vte':
                                command.extend(['--profile', 'vte'])
                            result = subprocess.run(command, text=True, capture_output=True, timeout=45)
                            if result.returncode == 2 and (negative := re.fullmatch(r'UNSUPPORTED ([1-9][0-9]*)\s*', result.stderr)):
                                entry['negative_receipts'][engine] = {
                                    'returncode': result.returncode, 'stderr': result.stderr,
                                    'unsupported_count': int(negative[1])}
                                continue
                            if result.returncode:
                                raise RuntimeError(f'{name} {engine}: {result.stderr}')
                            meta, state, extra = parse(result.stdout)
                            if engine in entry['states'] and entry['states'][engine] != state:
                                raise ValueError(f'{name} {engine} state changed across identical trials')
                            entry['states'][engine] = state
                            entry['projection_extra'][engine] = extra
                            entry['samples'].append({'trial': trial, 'engine': engine, **meta})
                        order.reverse()
                    entry['comparison'] = (comparison(entry['states']['jterm'], entry['states']['libvte'])
                        if not entry['negative_receipts'] else
                        {'fully_equal': False, 'negative_engines': sorted(entry['negative_receipts'])})
                    entry['median_mib_s'] = {engine: entry['measured_bytes'] / 1048576 * 1e9 /
                        statistics.median(row['elapsed_ns'] for row in entry['samples'] if row['engine'] == engine)
                        for engine in binaries if not state_only and any(row['engine'] == engine for row in entry['samples'])}
            report['status'] = ('matched' if all(row['comparison']['fully_equal']
                                                for row in report['workloads'].values()) else 'differences')
        except Exception as error:
            report['error'] = str(error)
            raise
        finally:
            json.dump(report, output, indent=2)
            output.write('\n')
    return int(report['status'] != 'matched')


if __name__ == '__main__':
    raise SystemExit(main())
