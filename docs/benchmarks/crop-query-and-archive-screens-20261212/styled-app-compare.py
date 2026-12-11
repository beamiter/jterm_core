#!/usr/bin/env python3
"""Measure actual captured Git output with bounded styled-history projection."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import runpy
import statistics
import subprocess
import tempfile

PROJECTION = runpy.run_path(str(Path(__file__).with_name('libvte-unicode-compare.py')))
STYLE_FIELDS = ['nonblank_styles', 'decorated_blank_styles', 'background_columns']


def compare(states, extra, verify_saved=64):
    common = min(verify_saved, *(state['history_rows'] for state in states.values()))
    selected = {}
    selected_style = {}
    offsets = {}
    for engine, state in states.items():
        offset = state['history_rows'] - common
        offsets[engine] = offset
        selected[engine] = {**state, 'history_rows': common,
            'row_text': state['row_text'][offset:],
            'nonblank_column_heads': [[row-offset, col, text]
                for row, col, text in state['nonblank_column_heads'] if row >= offset]}
        selected_style[engine] = {field: [[row[0]-offset, *row[1:]]
            for row in extra[engine].get(field, []) if row[0] >= offset] for field in STYLE_FIELDS}
    results = {}
    for engine, state in states.items():
        result = {'raw': PROJECTION['comparison'](state, states['ghostty']),
                  'observed_saved_rows': state['history_rows'], 'selected_saved_rows': common,
                  'source_row_offset': offsets[engine],
                  'common_suffix': PROJECTION['comparison'](selected[engine], selected['ghostty'])}
        if engine != 'libvte':
            common_result = result['common_suffix']
            for field in STYLE_FIELDS:
                left, right = selected_style[engine][field], selected_style['ghostty'][field]
                common_result[field + '_equal'] = left == right
                if left != right:
                    for index in range(max(len(left), len(right))):
                        a = left[index] if index < len(left) else None
                        b = right[index] if index < len(right) else None
                        if a != b:
                            common_result['first_' + field + '_difference'] = [a, b]
                            break
            common_result['styled_projection_equal'] = common_result['fully_equal'] and all(
                common_result[field + '_equal'] for field in STYLE_FIELDS)
        results[engine] = result
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--corpus', type=Path, required=True)
    parser.add_argument('--local-base', '--published', dest='local_base', type=Path, required=True)
    for name in ['preturn', 'candidate', 'ghostty', 'libvte']:
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--cpu', type=int, required=True)
    parser.add_argument('--trials', type=int, default=10)
    parser.add_argument('--mib', type=int, default=8)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--saved-rows', type=int, default=64)
    parser.add_argument('--ghostty-lines', type=int, default=64)
    args = parser.parse_args()
    if args.cpu not in os.sched_getaffinity(0) or args.trials < 1 or args.mib < 1:
        parser.error('available CPU and positive trials/MiB required')
    if not 0 <= args.saved_rows <= 984 or not 0 <= args.ghostty_lines <= 1024:
        parser.error('saved-rows must be0..984 and ghostty-lines0..1024')
    os.sched_setaffinity(0, {args.cpu})
    binaries = {name: getattr(args, name).resolve() for name in ['local_base', 'preturn', 'candidate', 'ghostty', 'libvte']}
    data = (args.corpus / 'git-output.bin').read_bytes()
    capture = json.loads((args.corpus / 'capture.json').read_text())
    if hashlib.sha256(data).hexdigest() != capture['output_sha256']:
        raise ValueError('captured Git bytes changed')
    report = {'schema': 'styled-application-feed/v1', 'status': 'failed', 'cpu': args.cpu,
              'binary_sha256': {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in binaries.items()},
              'payload_sha256': capture['output_sha256'], 'payload_bytes': len(data),
              'history_limit_arguments': {name: (args.saved_rows + 40 if args.saved_rows else 0) if name == 'libvte'
                                          else args.ghostty_lines if name == 'ghostty' else args.saved_rows for name in binaries},
              'requested_common_saved_rows': args.saved_rows,
              'trials': args.trials, 'timings': [], 'states': {}, 'projection': {}, 'checkpoints': []}

    def replay(engine, path, repeats):
        command = [str(binaries[engine]), str(path), str(repeats), str(report['history_limit_arguments'][engine])]
        if engine == 'ghostty':
            command.append('--grapheme-mode=on')
        result = subprocess.run(command, capture_output=True, text=True, timeout=45)
        if result.returncode:
            raise RuntimeError(f'{engine}: {result.stderr}')
        return PROJECTION['parse'](result.stdout)

    with args.output.open('x') as output:
        try:
            with tempfile.TemporaryDirectory(prefix='git-styled-feed-') as temporary:
                path = Path(temporary) / 'input.bin'
                segments = capture['segments']
                for index in [0, 1, len(segments)-1]:
                    segment = segments[index]
                    offset = segment['offset'] + segment['bytes']
                    path.write_bytes(data[:offset])
                    states, extra = {}, {}
                    for engine in binaries:
                        _, states[engine], extra[engine] = replay(engine, path, 1)
                    report['checkpoints'].append({'segment': index, 'offset': offset,
                                                 'states': states, 'projection': extra,
                                                 'comparison': compare(states, extra, args.saved_rows)})
                path.write_bytes(data)
                repeats = math.ceil(args.mib * 1048576 / len(data))
                report.update(repeats=repeats, measured_bytes=len(data)*repeats)
                names = list(binaries)
                for trial in range(args.trials):
                    order = names[trial % len(names):] + names[:trial % len(names)]
                    for engine in order:
                        meta, state, extra = replay(engine, path, repeats)
                        if engine in report['states'] and (state != report['states'][engine] or extra != report['projection'][engine]):
                            raise ValueError(f'{engine} projection changed across identical replays')
                        report['states'][engine] = state
                        report['projection'][engine] = extra
                        report['timings'].append({'trial': trial, 'engine': engine, **meta})
                report['comparison'] = compare(report['states'], report['projection'], args.saved_rows)
                report['median_mib_s'] = {engine: report['measured_bytes'] / 1048576 * 1e9 /
                    statistics.median(row['elapsed_ns'] for row in report['timings'] if row['engine'] == engine)
                    for engine in binaries}
                report['status'] = ('common_suffix_matched' if all(result['common_suffix'].get('styled_projection_equal', result['common_suffix']['fully_equal'])
                    for point in [report['comparison']] + [row['comparison'] for row in report['checkpoints']]
                    for result in point.values()) else 'differences')
        except Exception as error:
            report['error'] = str(error)
            raise
        finally:
            json.dump(report, output, indent=2)
            output.write('\n')
    return int(report['status'] != 'common_suffix_matched')


if __name__ == '__main__':
    raise SystemExit(main())
