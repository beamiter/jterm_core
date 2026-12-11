#!/usr/bin/env python3
"""Compare physical cell rendition using the opt-in rendition-v1 peer schema."""
import argparse
import collections
import csv
import itertools
import runpy
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile


def fixtures():
    return {
        'attributes': (b'\x1b[1;2;3;4;5;7;9mA\x1b[22;23;24;25;27;29mB', 0),
        'underline-styles': (b''.join(f'\x1b[4:{style}m{style}'.encode() for style in range(6)), 0),
        'palette-and-rgb': (b'\x1b[31;44mA\x1b[38;5;201;48;5;123mB\x1b[38;2;1;2;3;48;2;4;5;6mC\x1b[0mD', 0),
        'wide-physical-rendition': ('\x1b[1;3;4:3;38;2;9;8;7;48;2;6;5;4m界語\x1b[0mX'.encode(), 0),
        'wide-tail-overwrite': ('\x1b[1;3;48;2;1;2;3m界\x1b[0m\x1b[1;2HZ'.encode(), 0),
        'erase-background': (b'\x1b[41mAAAA\x1b[42m\x1b[1;2H\x1b[2X', 0),
        'retained-rendition': (b''.join(f'\x1b[1;3;4:{row % 6};38;5;{row};48;5;{255-row}mline{row}\r\n'.encode() for row in range(50)), 11),
    }


def state(binary, payload, history, rendition=True):
    command = [str(binary), str(payload), '1', str(history)]
    if rendition:
        command.append('--rendition-v1')
    fields = subprocess.check_output(
        command,
        text=True, timeout=30).strip().split(',')
    if len(fields) != 6 or int(fields[0]) <= 0:
        raise ValueError(f'invalid peer receipt {fields}')
    return fields[1:5]


STYLE_FIELDS = ('bold', 'italic', 'dim', 'blink', 'inverse', 'concealed', 'strike', 'underline')
CELL_FIELDS = ('width', 'scalars', *STYLE_FIELDS, 'fg', 'bg')


def hash_dump_row(checksum, cell):
    values = [int(cell['width'])]
    if cell['width'] != '2':
        scalars = [int(value, 16) for value in cell['scalars'].split('.') if value]
        values.extend([len(scalars), *scalars])
    values.extend(int(cell[field]) for field in (*STYLE_FIELDS, 'fg', 'bg'))
    for value in values:
        checksum = ((checksum ^ value) * 1099511628211) & ((1 << 64) - 1)
    return checksum


def difference_category(left, right, previous):
    fields = [field for field in CELL_FIELDS if left[field] != right[field]]
    if not fields:
        return None, fields
    if (left['width'] == right['width'] == '2'
            and set(fields) <= set(STYLE_FIELDS)
            and all(left[field] == '0' for field in STYLE_FIELDS)
            and previous is not None
            and previous['space'] == left['space'] and previous['row'] == left['row']
            and int(previous['col']) + 1 == int(left['col'])
            and previous['width'] == '1'
            and all(right[field] == previous[field] for field in STYLE_FIELDS)):
        return 'tail_style_matches_lead', fields
    if (fields == ['fg'] and left['width'] == right['width'] == '0'
            and left['scalars'] == right['scalars'] == '20'
            and all(left[field] == right[field] == '0' for field in STYLE_FIELDS)):
        return 'plain_blank_foreground', fields
    return 'unclassified', fields


def diagnose_pair(left_binary, right_binary, payload, repeats, history):
    command = [str(payload), str(repeats), str(history), '--dump-rendition-v1']
    with tempfile.TemporaryFile(mode='w+t') as errors:
        processes = []
        try:
            for binary in (left_binary, right_binary):
                processes.append(subprocess.Popen([str(binary.resolve()), *command],
                                                  stdout=subprocess.PIPE, stderr=errors, text=True))
            cursors = [process.stdout.readline().strip().split(',') for process in processes]
            if any(len(cursor) != 4 or cursor[0] != '#cursor' for cursor in cursors):
                raise ValueError(f'invalid diagnostic cursor {cursors}')
            readers = [csv.DictReader(process.stdout) for process in processes]
            expected_fields = ['space', 'row', 'col', *CELL_FIELDS]
            if any(reader.fieldnames != expected_fields for reader in readers):
                raise ValueError('diagnostic field schema mismatch')
            counts, fields, samples = collections.Counter(), collections.Counter(), {}
            checksums, cells, previous = [14695981039346656037] * 2, 0, None
            for left, right in itertools.zip_longest(*readers):
                if left is None or right is None:
                    raise ValueError('different diagnostic cell counts')
                if any(left[field] != right[field] for field in ('space', 'row', 'col')):
                    raise ValueError(f'different cell coordinates {left} {right}')
                checksums[0] = hash_dump_row(checksums[0], left)
                checksums[1] = hash_dump_row(checksums[1], right)
                category, changed = difference_category(left, right, previous)
                if category:
                    counts[category] += 1
                    fields.update(changed)
                    examples = samples.setdefault(category, [])
                    if len(examples) < 3:
                        examples.append({'jterm': left, 'ghostty': right,
                                         'fields': changed, 'preceding_jterm_cell': previous})
                previous = left
                cells += 1
            for process in processes:
                if process.wait(timeout=30) != 0:
                    errors.seek(0)
                    raise ValueError(errors.read())
            if cells != (history + 40) * 120:
                raise ValueError(f'unexpected diagnostic cell count {cells}')
            return {'cursor': {'jterm': cursors[0][1:], 'ghostty': cursors[1][1:]},
                    'cursor_matched': cursors[0] == cursors[1], 'cells': cells,
                    'physical_hash': {'jterm': f'{checksums[0]:016x}',
                                      'ghostty': f'{checksums[1]:016x}'},
                    'different_cells': sum(counts.values()), 'categories': dict(counts),
                    'different_fields': dict(fields), 'examples': samples}
        finally:
            for process in processes:
                if process.poll() is None:
                    process.terminate()
                    process.wait(timeout=5)


def diagnose_corpus(args):
    manifest = json.loads(args.corpus_manifest.read_text())
    workloads = runpy.run_path(str(args.workload_runner))['workloads'](True, True, True, True)
    report = {'schema': 'peer-rendition-cell-diagnostics-v1', 'status': 'incomplete',
              'scope': 'Every physical live/retained cell in the recorded 22 rendition-v1 workloads. '
                       'Tail-style and plain-blank foreground classifications describe stored '
                       'representation. Rendered GTK style has a separate pixel witness.',
              'manifest_sha256': hashlib.sha256(args.corpus_manifest.read_bytes()).hexdigest(),
              'runner_sha256': hashlib.sha256(args.workload_runner.read_bytes()).hexdigest(),
              'binary_sha256': {name: hashlib.sha256(path.read_bytes()).hexdigest()
                                for name, path in [('jterm', args.jterm), ('ghostty', args.ghostty)]},
              'workloads': {}}
    with args.output.open('x') as output:
        try:
            with tempfile.TemporaryDirectory(prefix='peer-rendition-corpus-') as temporary:
                payload = Path(temporary) / 'payload'
                for name, recorded in manifest['fixtures'].items():
                    data, _, history = workloads[name]
                    digest = hashlib.sha256(data).hexdigest()
                    if digest != recorded['payload_sha256'] or history != recorded['history_rows']:
                        raise ValueError(f'corpus identity mismatch for {name}')
                    payload.write_bytes(data)
                    result = diagnose_pair(args.jterm, args.ghostty, payload,
                                           recorded['repeats'], history)
                    result.update(payload_sha256=digest, repeats=recorded['repeats'], history_rows=history)
                    result['matches_recorded_hashes'] = {
                        engine: value == recorded['states'][engine][3]
                        for engine, value in result['physical_hash'].items()}
                    report['workloads'][name] = result
            report['cells_per_engine'] = sum(item['cells'] for item in report['workloads'].values())
            report['physical_matching_workloads'] = sum(item['different_cells'] == 0
                                                         for item in report['workloads'].values())
            report['unclassified_cells'] = sum(item['categories'].get('unclassified', 0)
                                                for item in report['workloads'].values())
            report['cursor_mismatches'] = sum(not item['cursor_matched'] for item in report['workloads'].values())
            report['recorded_hash_mismatches'] = sum(
                not matched for item in report['workloads'].values()
                for matched in item['matches_recorded_hashes'].values())
            report['status'] = 'analyzed'
        finally:
            json.dump(report, output, indent=2)
            output.write('\n')
    return int(report['unclassified_cells'] != 0 or report['cursor_mismatches'] != 0
               or report['recorded_hash_mismatches'] != 0)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--jterm', type=Path, required=True)
    parser.add_argument('--ghostty', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--corpus-manifest', type=Path,
                        help='classify every cell of the recorded rendition-v1 corpus')
    parser.add_argument('--workload-runner', type=Path,
                        help='frozen native-peer-ingest runner used by the corpus manifest')
    args = parser.parse_args()
    if args.corpus_manifest or args.workload_runner:
        if not (args.corpus_manifest and args.workload_runner):
            parser.error('--corpus-manifest and --workload-runner are required together')
        return diagnose_corpus(args)
    report = {'schema': 'peer-rendition-v1', 'status': 'failed',
              'scope': 'physical live and retained cells including wide continuation rendition; excludes active pen, underline color and overline',
              'binary_sha256': {name: hashlib.sha256(path.read_bytes()).hexdigest()
                                for name, path in [('jterm', args.jterm), ('ghostty', args.ghostty)]},
              'fixtures': {}}
    with args.output.open('x') as output:
        try:
            with tempfile.TemporaryDirectory(prefix='peer-rendition-') as temporary:
                for name, (data, history) in fixtures().items():
                    payload = Path(temporary) / name
                    payload.write_bytes(data)
                    left = state(args.jterm.resolve(), payload, history)
                    right = state(args.ghostty.resolve(), payload, history)
                    report['fixtures'][name] = {'payload_hex': data.hex(), 'history_rows': history,
                                                'jterm': left, 'ghostty': right, 'matched': left == right}
                sensitivity = report['sensitivity'] = {}
                for name, sgr in [('italic', 3), ('dim', 2), ('underline', 4),
                                  ('blink', 5), ('inverse', 7), ('strike', 9)]:
                    observations = sensitivity[name] = {}
                    for engine, binary in [('jterm', args.jterm), ('ghostty', args.ghostty)]:
                        payload.write_bytes(b'A')
                        base = state(binary.resolve(), payload, 0)
                        legacy_base = state(binary.resolve(), payload, 0, False)
                        payload.write_bytes(f'\x1b[{sgr}mA'.encode())
                        changed = state(binary.resolve(), payload, 0)
                        legacy_changed = state(binary.resolve(), payload, 0, False)
                        observations[engine] = {'rendition_changed': base != changed,
                                                'legacy_changed': legacy_base != legacy_changed}
                        if base == changed or legacy_base != legacy_changed:
                            raise ValueError(f'{engine} {name} sensitivity failed')
            report['status'] = 'passed' if all(item['matched'] for item in report['fixtures'].values()) else 'mismatch'
        finally:
            json.dump(report, output, indent=2)
            output.write('\n')
    return int(report['status'] != 'passed')


if __name__ == '__main__':
    raise SystemExit(main())
