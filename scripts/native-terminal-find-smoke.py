#!/usr/bin/env python3
"""Check visible Find navigation and keyboard ownership on private Xvfb seats.

A local raw-TTY fixture emits a bounded group of distinct matches. Verify
the highlighted occurrence itself as well as the decoded row, including a
repeat, reverse navigation, a live append and the return to terminal input.
"""
import argparse
from importlib import import_module
import json
from pathlib import Path
import shutil
import subprocess
import time


QUERY = 'hit814z'
PREFIX = 'target '
JOIN = ' twice '
HITS = ('Hit814z', 'HiT814z', 'HIT814Z', 'hit814Z', 'Hit814Z')
# The newest match appears near the bottom of the live viewport. The other
# three force jumps into history. The second row has two independent hits.
DISTANCES = (895, 643, 387, 6)
KEYS = {
    'ember': ('alt+Home', 'alt+Prior', 'alt+Next', 'alt+End'),
    'frost': ('ctrl+Home', 'ctrl+Up', 'ctrl+Down', 'ctrl+End'),
}


def highlight_rows(image, marker, number, occurrence, *, preview=False):
    """Count horizontal strips with the orange active Find background.

    The marker spans 14 cells. Measure pitch on that same row and account
    for the full decimal row number. Ordinary matches have a muted yellow
    background. Leave enough room for dark glyph strokes and antialiasing.
    """
    col = 14 + len(f' ROW {number:04d} {PREFIX}') + occurrence * len(QUERY + JOIN)
    pitch = marker['cell']
    x, y = round(marker['x'] + col * pitch), marker['y']
    width, height = round(len(QUERY) * pitch), round(2 * pitch)
    if min(width, height) < 1:
        return 0, 0
    patch = image.crop((x, y, x + width, y + height)).convert('RGB')
    pixels = patch.load()
    visible = 0
    for dy in range(height):
        count = 0
        for dx in range(width):
            red, green, blue = pixels[dx, dy]
            if preview:
                count += red > 85 and red >= green and green > blue + 20
            else:
                count += red > 135 and red > green + 40 and green > blue + 20
        visible += count * 3 >= width
    return visible, height


def active_hit(image, marker, number, occurrence, repeated):
    active, total = highlight_rows(image, marker, number, occurrence)
    other = highlight_rows(image, marker, number, 1 - occurrence)[0] if repeated else 0
    return {'active': active, 'total': total, 'other': other,
            'visible': total > 0 and active >= total * .85 and other <= 1}


def wait_for(predicate, description):
    deadline = time.monotonic() + 6
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(.06)
    raise AssertionError('timed out waiting for ' + description)


class FindTest:
    heading = ''
    labels = {
        distance: PREFIX + QUERY + (JOIN + QUERY if i == 1 else '') + ' 完成'
        for i, distance in enumerate(DISTANCES)
    }

    def __init__(self, app, output, actions=False, partial=False):
        self.app = app
        self.output = output
        self.actions = actions
        self.partial = partial
        if actions:
            first, left, right, third, last = HITS
            self.labels = {
                distance: PREFIX + text + ' 完成'
                for distance, text in zip(DISTANCES, (first, left + JOIN + right, third, last))
            }

    def check(self, result, capture, decode, _rows, xdo):
        result.update(scope='terminal-find', full_cli_reading_suite=False,
                      skipped_checks=['page-up', 'page-down', 'wheel-up',
                                      'scrollbar-drag', 'session-boundary'])
        lines = result['generated_lines']
        targets = [lines - distance for distance in DISTANCES]
        steps = []
        report = result['find'] = {'targets': targets, 'status': 'fail', 'steps': steps}
        first, prev, following, last = KEYS[self.app]
        received = self.output / 'received.bin'

        def read():
            data = received.read_bytes() if received.exists() else b''
            report['received_hex'] = data.hex()
            return data

        def settle(name, index, occurrence=0, keys=()):
            start = time.monotonic()
            if keys:
                xdo('key', '--clearmodifiers', '--delay', 30, *keys)
            number = targets[index]
            entry = {'name': name, 'target': number, 'occurrence': occurrence}
            steps.append(entry)
            previous = None
            while time.monotonic() < start + 6:
                image = capture()
                view = decode(image)
                marker = next((r for r in view if r['id'] == number % 1024), None)
                assert not read(), f'{name}: Find keys leaked to the child'
                if marker is not None:
                    check = active_hit(image, marker, number, occurrence, index == 1)
                    entry['highlight'] = check
                    signature = [(r['id'], r['y']) for r in view] if check['visible'] else None
                    if signature is not None and signature == previous:
                        entry['settled_ms'] = round((time.monotonic() - start) * 1000, 1)
                        entry['y'] = marker['y']
                        image.save(self.output / ('find-' + name + '.png'))
                        return marker['y']
                    previous = signature
                else:
                    previous = None
                time.sleep(.08)
            capture('find-' + name + '-timeout')
            raise AssertionError(f'Find target did not settle with a visible highlight: {entry}')

        def at_preview():
            # The floating controls can legitimately cover inactive row
            # markers. Confirm the last line and the complete query preview
            # above it before issuing the first navigation command.
            image = capture()
            view = decode(image)
            marker = next((r for r in view if r['id'] == targets[-1] % 1024), None)
            assert not read(), 'query input reached the terminal'
            if marker is None:
                return False
            visible, height = highlight_rows(image, marker, targets[-1], 0, preview=True)
            if not height or visible < height * .85:
                return False
            assert view[-1]['id'] == (lines - 1) % 1024, 'editing Find scrolled history'
            image.save(self.output / 'find-preview.png')
            return True

        xdo('key', '--clearmodifiers', 'ctrl+shift+f')
        time.sleep(.95)
        xdo('type', '--clearmodifiers', '--delay', 45, '--', QUERY)
        wait_for(at_preview, 'visible Find preview at the live edge')
        settle('first', 0, keys=(first,))
        settle('second', 1, keys=('F3',))
        settle('repeat', 1, 1, ('F3',))
        settle('third', 2, keys=('F3',))
        # Ember goes to the last occurrence in the previous row. Frost
        # deliberately lands at the beginning of the row in both directions.
        settle('previous-row', 1, int(self.app == 'ember'), (prev,))
        settle('next-row', 2, keys=(following,))
        settle('last', 3, keys=(last,))
        settle('row-wrap', 0, keys=(following,))
        settle('row-reverse-wrap', 3, keys=(prev,))
        settle('enter-wrap', 0, keys=('Return',))
        settle('shift-enter-wrap', 3, keys=('shift+Return',))

        before = settle('before-append', 1, keys=(first, following))
        with (self.output / 'control').open('w') as control:
            control.write('append 24\n')
        state = self.output / 'state.json'
        wait_for(lambda: json.loads(state.read_text())['rows'] == lines + 24, 'fixture append')
        time.sleep(.6)
        after = settle('after-append', 1)
        assert abs(before - after) <= 1, 'output shifted the selected line'
        settle('next-after-append', 2, keys=(following,))
        settle('previous-occurrence', 1, 1, ('shift+F3',))
        settle('previous-after-append', 0, keys=(prev,))
        settle('burst', 2, keys=('F3', 'F3', 'F3'))

        if self.actions:
            self.check_actions(report, settle, capture, xdo)
        xdo('key', '--clearmodifiers', 'Escape')
        time.sleep(.3)
        assert not read(), 'Find dismissal leaked to the child'
        xdo('key', '--clearmodifiers', 'k')
        wait_for(read, 'terminal input after dismissal')
        time.sleep(.2)
        assert read() == b'k', 'child did not receive exactly one plain k'
        capture('find-closed')
        report['status'] = 'pass'
        return True

    def check_actions(self, report, settle, capture, xdo):
        # xdotool runs xclip under the same isolated environment and
        # display as the keyboard driver. Never read a caller's clipboard.
        copies = report['copies'] = []
        report['batch_expectation'] = 'unchanged' if self.partial else 'complete'
        targets = report['targets']
        rows = ['▀' * 14 + f' ROW {number:04d} ' + self.labels[distance]
                for number, distance in zip(targets, DISTANCES)]

        def hold(modifier, key):
            xdo('keydown', modifier)
            xdo('keydown', key)
            time.sleep(.15)
            xdo('keyup', modifier)
            time.sleep(1.05)
            xdo('keyup', key)

        def copy(chord, expected, held=False, withheld=None):
            if held:
                hold(*chord.split('+'))
            else:
                xdo('key', '--clearmodifiers', chord)
            entry = {'chord': chord, 'held': held, 'expected': expected}
            copies.append(entry)
            if withheld:
                # The sole prior clipboard value is a known matching row.
                # Require the following keys to take effect before checking
                # that a partial batch left this clipboard unchanged.
                entry['withheld'] = True
                settle('partial-' + withheld, 2, keys=('F3',))
                settle('partial-back-' + withheld, 1, 1, ('shift+F3',))

            def copied():
                try:
                    out = xdo('exec', '--sync', 'xclip', '-selection', 'clipboard', '-o')
                except subprocess.CalledProcessError:
                    return False
                entry['observed'] = out.stdout
                return out.stdout == expected

            try:
                wait_for(copied, chord + ' exact clipboard')
            except AssertionError:
                capture('find-' + chord + '-timeout')
                raise

        # On an early modifier release the repeating key must never be
        # reinterpreted as query input or typed into the number field.
        copy('ctrl+y', HITS[3], held=True)
        settle('held-copy', 2)
        hold('alt', 'g')
        settle('held-number', 1, 1, ('3', 'Return'))
        copy('ctrl+y', HITS[2])
        settle('held-number-next', 2, keys=('F3',))

        # A six-digit entry must not silently become the valid prefix 00003.
        xdo('key', '--clearmodifiers', '--delay', 45, 'alt+g', *'000030', 'Return')
        settle('invalid-number', 2)
        xdo('key', '--clearmodifiers', 'Escape')
        copy('ctrl+y', HITS[3])
        settle('cancel-number', 2)

        # Select the second occurrence on a repeated row, forcing exact
        # original-case copies even in case-insensitive search mode.
        settle('number-three', 1, 1, ('alt+g', '3', 'Return'))
        copy('ctrl+y', HITS[2])
        copy('ctrl+shift+y', rows[1])
        if self.partial:
            copy('ctrl+alt+y', rows[1], withheld='rows')
            copy('ctrl+shift+alt+y', rows[1], withheld='hits')
        else:
            copy('ctrl+alt+y', '\n'.join(rows))
            copy('ctrl+shift+alt+y', '\n'.join(HITS))
        settle('after-copy', 1, 1)
        settle('after-copy-next', 2, keys=('F3',))
        xdo('key', '--clearmodifiers', '--delay', 1, 'alt+g', '2', 'Return')
        settle('rapid-number', 1)
        copy('ctrl+y', HITS[1])


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('app', choices=KEYS)
    parser.add_argument('mode', choices=['block', 'chat', 'unified', 'shell', 'vte'])
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--lines', type=int, default=4096)
    parser.add_argument('--workload', choices=['plain', 'mixed'], default='mixed')
    parser.add_argument('--actions', action='store_true',
                        help='also verify numbered jumps and exact X11 copies (needs xclip)')
    parser.add_argument('--expect-partial', action='store_true',
                        help='with --actions, require both batch copy attempts to be refused')
    parser.set_defaults(provider='codex', direct=False, session_scope=False, wheel_trials=0)
    args = parser.parse_args(argv)
    if not 1000 <= args.lines <= 1000000:
        parser.error('--lines must be between 1000 and 1000000')
    if args.expect_partial and not args.actions:
        parser.error('--expect-partial requires --actions')
    if args.actions and not shutil.which('xclip'):
        parser.error('--actions requires xclip')
    shared = import_module('native-cli-reading-smoke')
    find = FindTest(args.app, args.output.resolve(), args.actions, args.expect_partial)
    return shared.run_probe(args, long_history=True, reader_test=find)


if __name__ == '__main__':
    main()
