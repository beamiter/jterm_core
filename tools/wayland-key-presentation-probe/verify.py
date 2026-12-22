#!/usr/bin/env python3
"""Verify Forge input, submitted pixels and matched Wayland presentation."""

import argparse
from collections import defaultdict
import json
from pathlib import Path

from presentation_feedback import decode_presented, hardware_timing_reported


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read(path):
    return json.loads(path.read_text())


def events(path, prefix=''):
    return [json.loads(line[len(prefix):]) for line in path.read_text().splitlines()
            if line.startswith(prefix)]


def presented_commits(protocol, app_pid):
    pending = {}
    active = {}
    clocks = []
    presented = []
    for row in protocol:
        if row['pid'] != app_pid:
            continue
        kind = (row['direction'], row['class'], row['name'])
        match kind:
            case 1, 'wp_presentation', 'clock_id':
                clocks.append(row['args'][0])
            case 0, 'wp_presentation', 'feedback':
                identifier = row['feedback']
                require(identifier not in active, 'feedback was reused before its outcome')
                transaction = {'request': row}
                active[identifier] = transaction
                pending.setdefault(row['surface'], []).append(transaction)
            case 0, 'wl_surface', 'commit':
                for transaction in pending.pop(row['id'], []):
                    transaction['commit'] = row
            case 1, 'wp_presentation_feedback', 'sync_output':
                require(row['id'] in active, 'output targets an unknown feedback object')
                active[row['id']]['output_object'] = row['output_id']
            case 1, 'wp_presentation_feedback', 'presented' | 'discarded':
                require(row['id'] in active, 'outcome targets an unknown feedback object')
                transaction = active.pop(row['id'])
                if row['name'] == 'presented':
                    require('commit' in transaction, 'feedback presented before a surface commit')
                    transaction['presented'] = row
                    transaction['timing'] = decode_presented(row['args'])
                    presented.append(transaction)
    require(clocks == [1], 'the product connection did not establish CLOCK_MONOTONIC')
    return presented


def latency_percentiles(values):
    ordered = sorted(values)
    return {
        f'p{level}_ns': ordered[(len(ordered) * level + 99) // 100 - 1]
        for level in (50, 95, 99)
    }


def output_statistics(inputs):
    by_output = defaultdict(list)
    for item in inputs:
        by_output[item['output_object']].append(item)
    return [{
        'output_object': output,
        'samples': len(items),
        'hardware_timing_samples': sum(item['hardware_timing_reported'] for item in items),
        'requested_to_presented': latency_percentiles(
            item['presented_ns'] - item['requested_ns'] for item in items),
        'admitted_to_presented': latency_percentiles(
            item['presented_ns'] - item['admitted_ns'] for item in items),
        'pty_read_to_presented': latency_percentiles(
            item['presented_ns'] - item['pty_read_ns'] for item in items),
        'commit_to_presented': latency_percentiles(
            item['presented_ns'] - item['commit_ns'] for item in items),
    } for output, items in sorted(by_output.items())]


def verify(root, protocol=None, gdk=None, *, require_hardware_timing=False):
    identity = read(root / 'identity.json')
    build = identity['build']
    require(build['status'] == 'passed' and build['project'] == 'native_rectangle_probe', 'missing exact GTK pane fixture build')
    require(read(root / 'launch.json')['app_exit'] == 0, 'product did not exit cleanly')
    owner = read(root / 'pty-owner.json')
    require(owner['pid'] == owner['pgrp'] == owner['foreground_pgrp'] and owner['pid'] != identity['app_pid'],
            'the fixture did not own a native foreground PTY')
    past = read(root / 'input-dispatch.json')
    echoed = read(root / 'vt-output.json')
    trace, = events(root / 'application.log', 'JTERM_GTK_PRESENTATION_TRACE ')
    timing, = events(root / 'application.log', 'JTERM_GTK_TIMING ')
    require(trace['clock'] == 'glib_monotonic_us' and trace['dropped'] == 0, 'clock or trace coverage unavailable')
    inputs = [event for event in trace['events'] if event['event'] == 'input']
    frames = [event for event in trace['events'] if event['event'] == 'frame']
    require(len(past) == len(echoed) == len(inputs) > 0, 'input, admission and PTY echo counts differ')
    require(len({row['marker'] for row in past}) == len(past), 'echo markers must be unique')
    total_bytes = sum(len(bytes.fromhex(row['stream_hex'])) for row in echoed)
    require(total_bytes == timing['pty_bytes'] > 0, 'the PTY reader did not account for every fixture byte')
    protocol = events(root / 'protocol.jsonl') if protocol is None else protocol
    gdk = events(root / 'gdk-timings.jsonl') if gdk is None else gdk
    commits = defaultdict(list)
    for transaction in presented_commits(protocol, identity['app_pid']):
        commit = transaction['commit']
        if commit.get('marker_valid') and commit.get('marker') is not None:
            key = (commit['marker'], transaction['timing']['timestamp_ns'] // 1000)
            commits[key].append(transaction)
    verified = []
    for expected, echo, admission in zip(past, echoed, inputs):
        marker = expected['marker']
        revision = admission['revision']
        require((expected['key'], marker) == (echo['key'], echo['marker']), 'the PTY echoed a different input')
        admissible = [frame for frame in frames if frame['last_admitted_input_revision'] == revision
                      and frame['status'] == 'gdk_timestamp' and frame['presented_us'] is not None]
        matches = []
        for frame in admissible:
            readings = [row for row in gdk if row['frame_counter'] == frame['frame_counter'] and row['complete']
                        and row['presentation_time_us'] == frame['presented_us']]
            if len(readings) != 1:
                continue
            matches.extend((frame, tx) for tx in commits.get((marker, frame['presented_us']), ()))
        require(len(matches) == 1, f'input {revision} has no unique prepared frame and compositor outcome')
        frame, tx = matches[0]
        commit, feedback = tx['commit'], tx['presented']
        samples = commit['sample_bgr']
        require(len(samples) == 24 and all(pixel in ([0, 0, 0], [250, 250, 250]) for pixel in samples),
                'the submitted pixel readback has an unexpected palette or width')
        decoded = sum(1 << index for index, pixel in enumerate(samples) if pixel == [250, 250, 250])
        require(decoded == marker, 'the submitted pixel readback does not encode the expected marker')
        presentation = tx['timing']
        presented = presentation['timestamp_ns']
        admitted = admission['admitted_us'] * 1000
        require(expected['requested_ns'] <= min(admitted, echo['pty_read_ns'])
                and echo['pty_read_ns'] <= echo['before_write_ns'] <= commit['ns'] <= presented
                and admitted <= commit['ns'], 'input, PTY, commit and presentation clock ordering differs')
        require(tx.get('output_object', 0) > 0, 'the compositor did not associate an output')
        hardware_timing = hardware_timing_reported(presentation['flags'])
        if require_hardware_timing:
            require(hardware_timing,
                    f'input {revision} is missing hardware timestamp or completion feedback')
        verified.append({'input_revision': revision, 'key': expected['key'], 'marker': hex(marker),
                         'vt_stamp': {key: frame[key] for key in ('epoch', 'layout', 'revision', 'screen')},
                         'frame_counter': frame['frame_counter'], 'surface': commit['id'],
                         'commit_serial': commit['commit'], 'attached_buffer': commit['buffer'],
                         'feedback_object': feedback['id'], 'output_object': tx['output_object'],
                         'refresh_ns': presentation['refresh_ns'], 'feedback_flags': presentation['flags'],
                         'presentation_sequence': presentation['sequence'],
                         'hardware_timing_reported': hardware_timing,
                         'requested_ns': expected['requested_ns'],
                         'admitted_ns': admitted, 'pty_read_ns': echo['pty_read_ns'],
                         'commit_ns': commit['ns'], 'presented_ns': presented})
    require(len({(item['surface'], item['commit_serial']) for item in verified}) == len(verified),
            'distinct input markers were assigned to the same surface commit')
    return {'status': 'passed', 'clock': 'CLOCK_MONOTONIC', 'source_revision': build['source_revision'],
            'core_revision': build['core_revision'], 'binary_sha256': build['binaries']['native_rectangle_probe']['sha256'],
            'scope': 'synthetic Wayland keys, native foreground PTY, matched compositor feedback',
            'pty_bytes': total_bytes, 'inputs': verified,
            'output_statistics': output_statistics(verified)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('recording', type=Path)
    parser.add_argument('--require-hardware-timing', action='store_true',
                        help='require hardware timestamp and completion flags for every matched frame')
    args = parser.parse_args()
    result = verify(args.recording, require_hardware_timing=args.require_hardware_timing)
    print(json.dumps(result, indent=2))


if __name__ == '__main__':
    main()
