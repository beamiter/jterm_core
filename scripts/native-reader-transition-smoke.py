#!/usr/bin/env python3
"""Check Ember and Frost keyboard paging across a live Codex reader in Xvfb.

Use the same private terminal, launch verification, color markers and cleanup
as native-cli-reading-smoke.py. The regular append and wheel checks follow
the round trips below. No real account, network or interactive CLI is used.
"""
import argparse
from importlib import import_module
from pathlib import Path
import time

HEADINGS = {
    'reply': '• See ./src/main.rs:41 ',
    'question': '› Review ./src/main.rs:41 ',
    'activity': '• Ran cargo check ',
}

# Positions of the raw and resume controls in the shared fixed Xvfb layout.
TOGGLES = {'ember': ((530, 114), (452, 115)), 'frost': ((1034, 126), (1048, 115))}


def marker_ids(view):
    return [row['id'] for row in view]


def distance(newer, older):
    """Markers repeat every 1024 rows. Each observed page fits in one cycle."""
    return (newer[-1]['id'] - older[-1]['id']) % 1024


class ReaderTest:
    def __init__(self, app, surface, page_overlap, output):
        self.heading = HEADINGS[surface]
        self.surface = surface
        self.output = output
        self.toggles = TOGGLES[app]
        self.page_overlap = page_overlap

    def check(self, result, capture, decode, rows, xdo):
        latest = (result['generated_lines'] - 1) % 1024
        steps = []
        report = result['reader_transition'] = {
            'surface': self.surface, 'phase': 'before-append', 'status': 'fail', 'steps': steps,
        }

        def settle(name, matches, previous=None):
            # A painted terminal edge may precede the throttled conversation
            # update. Wait for steady markers instead of sending another key.
            deadline = time.monotonic() + 6
            label = 'reader-' + name
            prior = None
            view = []
            while time.monotonic() < deadline:
                image = capture()
                view = decode(image)
                if view and matches(view):
                    signature = [(r['id'], r['y'], r['height']) for r in view]
                    if signature == prior:
                        view = rows(label, image)
                        step = {'name': name, 'first': view[0]['id'],
                                'last': view[-1]['id'], 'count': len(view)}
                        steps.append(step)
                        if previous is not None:
                            step['overlap'] = self.page_overlap(previous, view)
                            assert step['overlap'], f'{name} has no complete marker in common'
                        return view
                    prior = signature
                else:
                    prior = None
                time.sleep(.08)
            capture(label + '-timeout')
            raise AssertionError(f'{name} did not settle, last markers {marker_ids(view)}')

        def key(name, direction, matches, previous=None, count=1):
            xdo('key', '--clearmodifiers', '--delay', 30, *([direction] * count))
            return settle(name, matches, previous)

        def toggle(name, point, matches):
            xdo('mousemove', *point)
            time.sleep(.2)
            xdo('mousedown', 1)
            time.sleep(.1)
            xdo('mouseup', 1)
            return settle(name, matches)

        def at_edge(view):
            return 4 <= len(view) <= 10 and view[-1]['id'] == latest

        def same(expected):
            return lambda view: marker_ids(view) == marker_ids(expected)

        def full_page(previous):
            # The original grid leaves about two rows of context. Allow
            # partially visible rows, but reject a second short step.
            return lambda view: len(view) >= 20 and len(view) - 5 <= distance(previous, view) <= len(view)

        edge = settle('live', at_edge)

        def near_edge(view):
            return len(view) >= 20 and 0 < distance(edge, view) < len(edge)

        first = key('history', 'Prior', near_edge, edge)
        second = key('earlier', 'Prior', full_page(first), first)
        key('later', 'Next', same(first), second)
        key('return', 'Next', same(edge), first)
        # Repeated keys can be collected into one frame. Their result must
        # match the same sequence of individual, settled key presses.
        key('rapid-up', 'Prior', same(second), count=2)
        key('rapid-down', 'Next', same(edge), count=2)

        # Enter the native grid through its uncovered lower rows. Page Down
        # must stop before an overlay could hide the intervening history.
        pointer = edge[-2]
        xdo('mousemove', pointer['x'] + int(pointer['cell'] * 7), pointer['y'] + 2)
        xdo('click', '--repeat', 4, '--delay', 80, 4)
        time.sleep(.5)
        wheel = settle('wheel', lambda view: len(view) >= 20 and 8 <= distance(edge, view) < 23)
        bridge = key('wheel-return', 'Next', near_edge, wheel)
        key('wheel-live', 'Next', same(edge), bridge)

        raw, resume = self.toggles
        native = toggle('raw', raw, lambda view: len(view) >= 20 and view[-1]['id'] == latest)
        older = key('raw-up', 'Prior', full_page(native), native)
        key('raw-down', 'Next', same(native), older)
        toggle('resume', resume, same(edge))
        received = self.output / 'received.bin'
        data = received.read_bytes() if received.exists() else b''
        report['received_hex'] = data.hex()
        assert b'\x1b[5' not in data and b'\x1b[6' not in data, 'paging reached the CLI'
        report['status'] = 'pass'


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('app', choices=TOGGLES)
    parser.add_argument('mode', choices=['block', 'chat'])
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--surface', choices=HEADINGS, default='reply')
    parser.add_argument('--lines', type=int, default=4096)
    parser.set_defaults(provider='codex', direct=False, session_scope=False,
                        wheel_trials=0, workload='plain')
    args = parser.parse_args(argv)
    if not 1000 <= args.lines <= 1000000:
        parser.error('--lines must be between 1000 and 1000000')
    shared = import_module('native-cli-reading-smoke')
    reader = ReaderTest(args.app, args.surface, shared.page_overlap, args.output.resolve())
    return shared.run_probe(args, long_history=True, reader_test=reader)


if __name__ == '__main__':
    main()
