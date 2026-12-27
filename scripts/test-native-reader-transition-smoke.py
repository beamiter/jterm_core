#!/usr/bin/env python3
"""Exercise the Codex reader transition checks without a display or provider."""
from importlib import import_module
import itertools
from pathlib import Path
import unittest
from unittest import mock

driver = import_module('native-reader-transition-smoke')


class ReaderTests(unittest.TestCase):
    def exercise(self, glitch=None):
        # The newest marker wraps from 1023 back to 0 in this fixture.
        result = {'generated_lines': 1026}
        offset = 0
        raw = False

        def frame(*_):
            count = 35 if offset or raw else 7
            return [{'id': (2 - offset - count + i) % 1024, 'x': 330,
                     'y': 100 + i * 18, 'cell': 8, 'height': 9}
                    for i in range(count)]

        def xdo(operation, *args):
            nonlocal raw, offset
            if operation == 'key':
                for key in args:
                    if key == 'Prior':
                        if offset or raw:
                            offset += {'gap': 35, 'under': 18}.get(glitch, 33)
                        else:
                            offset += 33 if glitch == 'overshoot' else 5
                        if glitch == 'repeat':
                            break
                    if key == 'Next':
                        if offset > 33:
                            offset -= 33
                        elif 5 < offset and not raw and glitch != 'wheel':
                            offset = 5
                        else:
                            offset = 0
            elif operation == 'click':
                offset = 12
            elif operation == 'mouseup':
                raw = not raw or glitch == 'raw'

        def overlap(a, b):
            return sorted(set(driver.marker_ids(a)) & set(driver.marker_ids(b)))

        output = mock.MagicMock()
        log = output / 'received.bin'
        log.exists.return_value = glitch == 'leak'
        log.read_bytes.return_value = b'\x1b[5~'
        reader = driver.ReaderTest('ember', 'reply', overlap, output)
        with mock.patch.object(driver.time, 'sleep'), mock.patch.object(
                driver.time, 'monotonic', side_effect=itertools.count(step=.2)):
            reader.check(result, frame, lambda pixels: pixels, lambda _, pixels: pixels, xdo)
        return result['reader_transition']

    def test_round_trips_cross_marker_wrap_and_resume_live(self):
        report = self.exercise()
        self.assertEqual(report['status'], 'pass')
        steps = {step['name']: step for step in report['steps']}
        self.assertEqual(steps['history']['overlap'], [1019, 1020])
        self.assertEqual(steps['resume']['last'], 1)
        self.assertEqual(steps['resume']['count'], 7)

    def test_incomplete_round_trips_fail(self):
        for fault in ['overshoot', 'gap', 'under', 'repeat', 'wheel', 'raw', 'leak']:
            with self.subTest(fault=fault), self.assertRaises(AssertionError):
                self.exercise(fault)

    def test_each_surface_uses_the_dedicated_codex_probe(self):
        for surface, heading in driver.HEADINGS.items():
            shared = mock.Mock()
            with mock.patch.object(driver, 'import_module', return_value=shared):
                driver.main(['frost', 'chat', '--surface', surface,
                             '--binary', 'candidate', '--output', 'evidence'])
            args, = shared.run_probe.call_args.args
            kwargs = shared.run_probe.call_args.kwargs
            self.assertEqual(args.binary, Path('candidate'))
            self.assertEqual(args.provider, 'codex')
            self.assertEqual(args.workload, 'plain')
            self.assertTrue(kwargs['long_history'])
            self.assertEqual(kwargs['reader_test'].heading, heading)
            self.assertNotIn('\0', heading)


if __name__ == '__main__':
    unittest.main()
