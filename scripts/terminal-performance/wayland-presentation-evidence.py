#!/usr/bin/env python3
"""Extract compositor presentation receipts from an isolated Wayland client trace."""

import argparse
from collections import defaultdict
import json
from pathlib import Path
import re
import runpy


FEEDBACK = runpy.run_path(str(Path(__file__).with_name('presentation_feedback.py')))
decode_presented = FEEDBACK['decode_presented']
hardware_timing_reported = FEEDBACK['hardware_timing_reported']

REQUEST = re.compile(r'-> wp_presentation[@#](\d+)\.feedback\(wl_surface[@#](\d+), new id wp_presentation_feedback[@#](\d+)\)')
COMMIT = re.compile(r'-> wl_surface[@#](\d+)\.commit\(\)')
CLOCK = re.compile(r'\bwp_presentation[@#](\d+)\.clock_id\((\d+)\)')
OUTPUT = re.compile(r'\bwp_presentation_feedback[@#](\d+)\.sync_output\(wl_output[@#](\d+)\)')
PRESENTED = re.compile(r'\bwp_presentation_feedback[@#](\d+)\.presented\(([^)]*)\)')
DISCARDED = re.compile(r'\bwp_presentation_feedback[@#](\d+)\.discarded\(\)')


def extract(lines):
    waiting = defaultdict(list)
    surface_commits = defaultdict(int)
    clocks = {}
    pending = {}
    receipts = []

    for line_number, line in enumerate(lines, 1):
        if match := REQUEST.search(line):
            manager, surface, identity = map(int, match.groups())
            if identity in pending:
                raise ValueError(f'line {line_number}: duplicate live feedback id {identity}')
            event = {'feedback_id': identity, 'presentation_manager': manager, 'surface_id': surface,
                     'request_line': line_number, 'commit': None, 'outputs': [], 'status': 'pending'}
            pending[identity] = event
            waiting[surface].append(event)
            receipts.append(event)
        elif match := COMMIT.search(line):
            surface = int(match[1])
            surface_commits[surface] += 1
            for event in waiting.pop(surface, ()):
                event['commit'] = surface_commits[surface]
                event['commit_line'] = line_number
        elif match := CLOCK.search(line):
            manager, clock = map(int, match.groups())
            clocks[manager] = clock
        elif match := OUTPUT.search(line):
            identity, output = map(int, match.groups())
            if identity not in pending:
                raise ValueError(f'line {line_number}: output event has no recorded feedback request')
            pending[identity]['outputs'].append(output)
        else:
            present = PRESENTED.search(line)
            discard = None if present else DISCARDED.search(line)
            outcome = present or discard
            if not outcome:
                continue
            identity = int(outcome[1])
            event = pending.pop(identity, None)
            if event is None or event['commit'] is None:
                raise ValueError(f'line {line_number}: feedback has no observed surface commit')
            event['outcome_line'] = line_number
            if present:
                try:
                    decoded = decode_presented([int(value) for value in present[2].split(',')])
                except ValueError as error:
                    raise ValueError(f'line {line_number}: {error}') from error
                event.update(decoded)
                event.update(status='presented', refresh_ns=decoded['refresh_ns'] or None,
                             hardware_clock=bool(decoded['flags'] & FEEDBACK['HW_CLOCK']),
                             hardware_completion=bool(decoded['flags'] & FEEDBACK['HW_COMPLETION']),
                             hardware_timing_reported=hardware_timing_reported(decoded['flags']))
            else:
                event['status'] = 'discarded'

    for event in receipts:
        event['clock_id'] = clocks.get(event['presentation_manager'])
    return receipts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('trace', type=Path, help='actual WAYLAND_DEBUG client log from the measured process')
    parser.add_argument('--surface', type=int, help='include only this observed Wayland surface id')
    args = parser.parse_args()
    with args.trace.open(errors='replace') as log:
        rows = extract(log)
    rows = [row for row in rows if args.surface is None or row['surface_id'] == args.surface]
    print(json.dumps({'schema': 'jterm-wayland-presentation-evidence/1', 'scope': 'actual compositor protocol receipts',
                      'presented_count': sum(row['status'] == 'presented' for row in rows),
                      'clock_identity': 'numeric per manager, null when registration was absent from the trace',
                      'feedback': rows}, indent=2))


if __name__ == '__main__':
    main()
