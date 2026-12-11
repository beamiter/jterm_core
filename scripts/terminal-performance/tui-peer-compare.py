#!/usr/bin/env python3
"""Replay live application checkpoints through independent public VT peers."""
import argparse
import hashlib
import json
from pathlib import Path
import runpy
import subprocess
import tempfile

COMMON = runpy.run_path(str(Path(__file__).with_name('libvte-unicode-compare.py')))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--capture', type=Path, required=True)
    parser.add_argument('--jterm', type=Path, required=True)
    parser.add_argument('--ghostty', type=Path, required=True)
    parser.add_argument('--libvte', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--ghostty-grapheme-mode', choices=['default', 'on', 'off'], default='default')
    args = parser.parse_args()
    binaries = {name: getattr(args, name).resolve() for name in ['jterm', 'ghostty', 'libvte']}
    data = (args.capture / 'output.bin').read_bytes()
    checkpoints = sorted((json.loads(path.read_text()) for path in args.capture.glob('checkpoint-*.json')),
                         key=lambda row: row['step'])
    report = {'schema': 'application-tui-peer/v1', 'status': 'failed',
              'scope': 'exact live Vim byte prefixes captured through real VTE GUI/PTY; raw UTF8 rows, nonblank logical column selections and cursor. Styles and rendered pixels unverified.',
              'binary_sha256': {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in binaries.items()},
              'checkpoints': []}
    with args.output.open('x') as output:
        try:
            with tempfile.TemporaryDirectory(prefix='tui-peer-prefix-') as directory:
                payload = Path(directory) / 'prefix.bin'
                for point in checkpoints:
                    prefix = data[:point['offset']]
                    if hashlib.sha256(prefix).hexdigest() != point['prefix_sha256']:
                        raise ValueError('capture prefix changed')
                    payload.write_bytes(prefix)
                    row = {'capture': point, 'states': {}, 'extra': {}, 'comparisons': {}}
                    report['checkpoints'].append(row)
                    for name, binary in binaries.items():
                        command = [str(binary), str(payload), '1', '64']
                        if name == 'ghostty' and args.ghostty_grapheme_mode != 'default':
                            command.append('--grapheme-mode=' + args.ghostty_grapheme_mode)
                        result = subprocess.run(command,
                                                text=True, capture_output=True, timeout=40)
                        if result.returncode:
                            raise RuntimeError(f'{point["label"]} {name}: {result.stderr}')
                        meta, state, extra = COMMON['parse'](result.stdout)
                        row['states'][name] = state
                        row['extra'][name] = extra
                    reference = row['states']['libvte']
                    if reference['cursor'] != point['cursor0']:
                        raise ValueError('VTE replay cursor differs from actual live PTY checkpoint')
                    if len(reference['nonblank_column_heads']) < 100:
                        raise ValueError('checkpoint is not a populated live TUI')
                    for name in ['jterm', 'ghostty']:
                        comparison = COMMON['comparison'](row['states'][name], reference)
                        comparison['cursor_matches_live_pty'] = row['states'][name]['cursor'] == point['cursor0']
                        row['comparisons'][name] = comparison
            report['status'] = ('matched' if all(check['fully_equal'] for point in report['checkpoints']
                                                for check in point['comparisons'].values()) else 'differences')
        except Exception as error:
            report['error'] = str(error)
            raise
        finally:
            json.dump(report, output, indent=2)
            output.write('\n')
    return int(report['status'] != 'matched')


if __name__ == '__main__':
    raise SystemExit(main())
