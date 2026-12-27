#!/usr/bin/env python3
"""Exercise terminal Find pixel and input checks without a display."""
from importlib import import_module
import itertools
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

from PIL import Image

find = import_module('native-terminal-find-smoke')


def frame(number, marker, occurrence=0, color=(186, 108, 33), height=16):
    image = Image.new('RGB', (930, 200))
    # The fixture has 14 color cells and a literal ROW prefix. Use the
    # fixture layout directly rather than invoking the decoder under test.
    col = 14 + len(f' ROW {number:04d} target ') + 14 * occurrence
    x = marker['x'] + col * 8
    image.paste(color, (x, marker['y'], x + 56, marker['y'] + height))
    return image


class FindTests(unittest.TestCase):
    def test_only_the_expected_complete_occurrence_qualifies(self):
        marker = {'x': 5, 'cell': 8, 'y': 12}
        for number in [23, 54321, 100000]:
            for color in [(248, 169, 47), (186, 108, 33)]:
                image = frame(number, marker, 1, color)
                self.assertTrue(find.active_hit(image, marker, number, 1, True)['visible'])
                self.assertFalse(find.active_hit(image, marker, number, 0, True)['visible'])
                image.paste(color, (0, 0, image.width, image.height))
                self.assertFalse(find.active_hit(image, marker, number, 1, True)['visible'])
            for color, height in [((153, 135, 79), 16), ((248, 169, 47), 11), ((186, 108, 33), 5)]:
                image = frame(number, marker, color=color, height=height)
                self.assertFalse(find.active_hit(image, marker, number, 0, False)['visible'])

    def exercise(self, app, directory, fault=None, actions=False, partial=False):
        output = Path(directory)
        probe = find.FindTest(app, output, actions, partial)
        result = {'generated_lines': 1026}
        (output / 'state.json').write_text('{"rows": 1050}')
        log = output / 'received.bin'
        hits = [(131, 0), (383, 0), (383, 1), (639, 0), (1020, 0)]
        index = 4

        def marker():
            shifted = fault == 'moved' and (output / 'control').exists()
            return {'x': 15, 'cell': 8, 'y': 20 if shifted else 12, 'id': hits[index][0]}

        def capture(*_):
            number, occurrence = hits[index]
            return frame(number, marker(), 0 if fault == 'occurrence' else occurrence)

        def decode(_image):
            return [marker(), {'id': 1, 'y': 195}]

        number = None
        held = set()
        clipboard = ''
        values = ['Hit814z', 'HiT814z', 'HIT814Z', 'hit814Z', 'Hit814Z']
        rows = ['▀' * 14 + f' ROW {n:04d} target {text} 完成' for n, text in [
            (131, 'Hit814z'), (383, 'HiT814z twice HIT814Z'), (639, 'hit814Z'), (1020, 'Hit814Z')]]

        def xdo(operation, *args):
            nonlocal index, number, clipboard
            if operation == 'exec':
                self.assertEqual(args, ('--sync', 'xclip', '-selection', 'clipboard', '-o'))
                return SimpleNamespace(stdout=clipboard)
            if operation == 'keyup':
                held.remove(args[0])
                if args[0] == 'alt' and fault == 'held':
                    number = 'g'
                return
            if operation == 'keydown':
                held.add(args[0])
                if len(held) == 1:
                    return
                args = ('+'.join(sorted(held)),)
            elif operation != 'key':
                return
            for key in args:
                if not isinstance(key, str) or key.startswith('--'):
                    continue
                if key == 'alt+g':
                    number = ''
                elif number is not None:
                    if key == 'Escape':
                        number = None
                    elif key == 'Return':
                        if number.isdigit() and 1 <= int(number) <= len(hits):
                            index = int(number) - 1
                            number = None
                    else:
                        number += key
                        if fault == 'clipped':
                            number = number[:5]
                elif key == 'ctrl+y':
                    clipboard = values[index].lower() if fault == 'case' else values[index]
                elif key == 'ctrl+shift+y':
                    clipboard = rows[[0, 1, 1, 2, 3][index]]
                elif partial and key in ['ctrl+alt+y', 'ctrl+shift+alt+y'] and fault != key:
                    continue
                elif key == 'ctrl+alt+y':
                    clipboard = '\n'.join(rows + ([rows[1]] if fault == 'duplicate-row' else []))
                elif key == 'ctrl+shift+alt+y':
                    clipboard = '\n'.join(values) + ('\n' if fault == 'newline' else '')
                elif key in ['alt+Home', 'ctrl+Home']:
                    index = 0
                elif key in ['alt+End', 'ctrl+End']:
                    index = 4
                elif key in ['alt+Next', 'ctrl+Down']:
                    index = [1, 3, 3, 4, 0][index]
                elif key in ['alt+Prior', 'ctrl+Up']:
                    index = [4, 0, 0, 2 if app == 'ember' else 1, 3][index]
                elif key in ['F3', 'Return']:
                    index = (index + 1) % len(hits)
                    if fault == 'burst':
                        break
                elif key in ['shift+F3', 'shift+Return']:
                    index = (index - 1) % len(hits)
                elif key == 'Escape' and fault == 'leak':
                    log.write_bytes(b'\x1b')
                elif key == 'k':
                    log.write_bytes(b'kk' if fault == 'extra' else b'k')

        with mock.patch.object(find.time, 'sleep'), mock.patch.object(
                find.time, 'monotonic', side_effect=itertools.count(step=.1)):
            self.assertTrue(probe.check(result, capture, decode, None, xdo))
        self.assertEqual((output / 'control').read_text(), 'append 24\n')
        return result

    def test_both_row_conventions_and_append(self):
        for app in find.KEYS:
            with self.subTest(app=app), tempfile.TemporaryDirectory() as output:
                result = self.exercise(app, output)
                self.assertEqual(result['scope'], 'terminal-find')
                report = result['find']
                self.assertEqual(report['status'], 'pass')
                self.assertEqual(report['received_hex'], '6b')
                self.assertEqual(len(report['steps']), 17)

    def test_navigation_and_input_failures_are_detected(self):
        for fault in ['occurrence', 'burst', 'moved', 'leak', 'extra']:
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as output:
                with self.assertRaises(AssertionError):
                    self.exercise('frost', output, fault)

    def test_action_shortcuts_preserve_source_case_and_physical_rows(self):
        for app in find.KEYS:
            with self.subTest(app=app), tempfile.TemporaryDirectory() as output:
                report = self.exercise(app, output, actions=True)['find']
                self.assertEqual(len(report['steps']), 26)
                self.assertEqual(len(report['copies']), 8)
                self.assertTrue(report['copies'][0]['held'])
                self.assertEqual(report['received_hex'], '6b')

    def test_action_corruption_and_stuck_keys_are_detected(self):
        for fault in ['case', 'held', 'clipped', 'duplicate-row', 'newline']:
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as output:
                with self.assertRaises(AssertionError):
                    self.exercise('ember', output, fault, actions=True)

    def test_partial_scope_checks_both_refusals_after_real_navigation(self):
        with tempfile.TemporaryDirectory() as output:
            report = self.exercise('frost', output, actions=True, partial=True)['find']
            self.assertEqual(len(report['steps']), 30)
            self.assertEqual(report['batch_expectation'], 'unchanged')
            self.assertEqual(sum(bool(c.get('withheld')) for c in report['copies']), 2)
        for chord in ['ctrl+alt+y', 'ctrl+shift+alt+y']:
            with self.subTest(chord=chord), tempfile.TemporaryDirectory() as output:
                with self.assertRaises(AssertionError):
                    self.exercise('frost', output, chord, actions=True, partial=True)

    def test_partial_cli_sets_explicit_clipboard_scope(self):
        shared = mock.Mock()
        with mock.patch.object(find, 'import_module', return_value=shared), mock.patch.object(
                find.shutil, 'which', return_value='/usr/bin/xclip'):
            find.main(['frost', 'unified', '--binary', 'candidate', '--output', 'evidence',
                       '--lines', '100000', '--actions', '--expect-partial'])
        reader = shared.run_probe.call_args.kwargs['reader_test']
        self.assertTrue(reader.actions)
        self.assertTrue(reader.partial)
        self.assertEqual(reader.labels[643], 'target HiT814z twice HIT814Z 完成')

    def test_shared_fixture_scope_and_labels(self):
        shared = mock.Mock()
        with mock.patch.object(find, 'import_module', return_value=shared):
            find.main(['ember', 'block', '--binary', 'candidate', '--output', 'evidence'])
        args, = shared.run_probe.call_args.args
        kwargs = shared.run_probe.call_args.kwargs
        self.assertEqual(args.provider, 'codex')
        self.assertTrue(kwargs['long_history'])
        reader = kwargs['reader_test']
        self.assertEqual(reader.heading, '')
        self.assertEqual(set(reader.labels), {895, 643, 387, 6})
        self.assertEqual(sum(v.count('hit814z') for v in reader.labels.values()), 5)


if __name__ == '__main__':
    unittest.main()
