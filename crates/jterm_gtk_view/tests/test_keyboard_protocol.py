#!/usr/bin/env python3
"""Keep physical keyboard injection on the fixture's private compositor."""
from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import types
import unittest
from unittest import mock


MODULE = runpy.run_path(str(Path(__file__).with_name('keyboard_protocol.py')))


class KeyboardControllerTests(unittest.TestCase):
    def exercise_physical_case(self, root, result):
        exercise = MODULE['exercise']
        environment = {'WAYLAND_DISPLAY': 'private-wayland', 'XDG_RUNTIME_DIR': '/private-runtime'}
        destination = root / 'keyboard-protocol'

        def launch(_):
            (destination / 'state.json').write_text(json.dumps({'case': 0, 'status': 'ready'}))
            (destination / 'case-00.json').write_text(json.dumps({'status': 'passed'}))
            (destination / 'result.json').write_text(json.dumps({'status': 'passed'}))

        def wait(_, predicate):
            value = predicate()
            self.assertTrue(value)
            return value

        physical = {'id': 'physical', 'keys': [], 'physical_shift_a': True}
        with mock.patch.dict(exercise.__globals__, {'CASES': [physical]}), \
                mock.patch.object(MODULE['subprocess'], 'run', return_value=result) as client, \
                redirect_stdout(io.StringIO()):
            try:
                exercise(root, launch, mock.Mock(), wait, Path('/fixture/native-keyboard'), environment)
            finally:
                self.assertEqual(client.call_args.args[0], ['/fixture/native-keyboard', '30', 'shift'])
                self.assertIs(client.call_args.kwargs['env'], environment)

    def test_physical_client_uses_private_display_environment(self):
        result = types.SimpleNamespace(stdout='US keymap ready\n', stderr='', check_returncode=lambda: None)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.exercise_physical_case(root, result)
            self.assertEqual((root / 'keyboard-protocol/physical-keymap.log').read_text(), 'US keymap ready\n')

    def test_failed_client_diagnostics_are_retained_before_raising(self):
        def fail():
            raise subprocess.CalledProcessError(1, ['/fixture/native-keyboard'])
        result = types.SimpleNamespace(stdout='', stderr='private compositor unavailable\n', check_returncode=fail)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.assertRaises(subprocess.CalledProcessError):
                self.exercise_physical_case(root, result)
            self.assertEqual((root / 'keyboard-protocol/physical-keymap.log').read_text(), 'private compositor unavailable\n')


if __name__ == '__main__':
    unittest.main()
