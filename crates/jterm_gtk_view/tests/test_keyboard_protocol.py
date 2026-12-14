#!/usr/bin/env python3
"""Exercise keyboard capture and private compositor input without a desktop."""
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


class KeyboardWitnessTests(unittest.TestCase):
    def capture(self, case, chunks, **options):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.repeat = self.root / 'repeat-00.json'
        pending = [case['reply'], *chunks]

        def read(_, limit):
            data = pending.pop(0)
            if len(data) > limit:
                pending.insert(0, data[limit:])
            return data[:limit]

        def submit(_):
            # The controller won't release a held key before the PTY acknowledges repeat.
            if case.get('hold') and options.get('wait_for_expected'):
                self.assertTrue(self.repeat.exists())
            MODULE['save'](self.root / 'sent.json', {'case': 0})

        witness = MODULE['witness']
        self.receive = mock.Mock(wraps=MODULE['read_until_quiet'])
        fixtures = dict(os=mock.Mock(read=read), tty=mock.Mock(), termios=mock.Mock(),
                        select=mock.Mock(select=lambda *_: ([0] if pending else [], [], [])),
                        time=mock.Mock(wraps=MODULE['time'], sleep=submit),
                        read_until_quiet=self.receive)
        with mock.patch.dict(witness.__globals__, fixtures):
            witness(self.root, cases=[case], **options)
        return json.loads((self.root / 'case-00.json').read_text())

    def test_wait_for_expected_is_opt_in(self):
        case = dict(id='text', setup=b'', reply=b'\x1b[?0u', expected=b'ab')
        self.capture(case, [b'a', b'b'])
        self.receive.assert_called_once_with(minimum=0)
        self.capture(case, [b'a', b'b'], wait_for_expected=True)
        self.receive.assert_called_once_with(minimum=2)

    def test_precommit_failure_stops_capture_and_preserves_the_receipt(self):
        def precommit(root, record):
            self.assertEqual(json.loads((root / 'state.json').read_text()),
                             {'case': 0, 'status': 'ready'})
            record['premature_hex'] = b'ni'.hex()
            raise AssertionError('preedit leaked')

        case = dict(id='ime', setup=b'', reply=b'\x1b[?31u', expected='你'.encode(),
                    on_ready=precommit)
        with self.assertRaisesRegex(AssertionError, 'preedit leaked'):
            self.capture(case, [case['expected']], wait_for_expected=True)
        self.receive.assert_not_called()
        receipt = json.loads((self.root / 'case-00.json').read_text())
        self.assertEqual(receipt['status'], 'failed')
        self.assertEqual(receipt['premature_hex'], '6e69')
        self.assertFalse((self.root / 'result.json').exists())

    def test_default_hold_does_not_require_a_repeat_handshake(self):
        case = next(case for case in MODULE['CASES'] if case.get('hold'))
        record = self.capture(case, [b'\x1b[97u\x1b[97;1:2u\x1b[97;1:3u'])
        self.assertFalse(self.repeat.exists())
        self.receive.assert_called_once_with(release=b'')
        self.assertEqual(record['repeat_count'], 1)

    def test_split_repeat_authorizes_release_and_preserves_every_byte(self):
        release = b'\x1b[97;1:3u'
        case = dict(id='held', setup=b'', reply=b'\x1b[?2u', hold='a',
                    repeat_records=(b'a', b'a', release))
        record = self.capture(case, [b'a', b'aa', release[:4], release[4:]], wait_for_expected=True)
        self.assertEqual(json.loads(self.repeat.read_text()), {'prefix': b'aa'.hex()})
        self.receive.assert_called_once_with(release=release)
        self.assertEqual(record['repeat_count'], 2)
        self.assertEqual(record['actual_input_hex'], (b'aaa' + release).hex())

    def test_missing_or_wrong_repeat_never_authorizes_release(self):
        case = next(case for case in MODULE['CASES'] if case.get('hold'))
        press = b'\x1b[97u'
        for chunks, error in (([press], TimeoutError), ([press, b''], RuntimeError),
                              ([press, b'\x1b[97;1:3u'], AssertionError)):
            with self.subTest(chunks=chunks):
                with self.assertRaises(error):
                    self.capture(case, chunks, wait_for_expected=True)
                self.assertFalse(self.repeat.exists())
                self.assertFalse((self.root / 'sent.json').exists())
                self.assertEqual(json.loads((self.root / 'state.json').read_text())['status'], 'failed')

    def test_repeat_requires_exactly_one_release(self):
        case = next(case for case in MODULE['CASES'] if case.get('hold'))
        prefix = b'\x1b[97u\x1b[97;1:2u'
        for count in (0, 2):
            with self.subTest(count=count):
                chunks = [prefix] + [b'\x1b[97;1:3u'] * count
                with self.assertRaises(AssertionError):
                    self.capture(case, chunks, wait_for_expected=True)
                record = json.loads((self.root / 'case-00.json').read_text())
                self.assertEqual(record['status'], 'failed')
                self.assertEqual(record['actual_input_hex'], b''.join(chunks).hex())


class KeyboardControllerTests(unittest.TestCase):
    def test_slow_input_waits_for_the_boundary_and_keeps_trailing_duplicates(self):
        receive = MODULE['read_until_quiet']
        for boundary in ({'minimum': 3}, {'release': b'up'}):
            with self.subTest(boundary=boundary):
                ready = ([0], [], [])
                poll = mock.Mock(side_effect=[ready, ready, ready, ([], [], [])])
                read = mock.Mock(side_effect=[b'a', b'up', b'up'])
                with mock.patch.object(MODULE['select'], 'select', poll), \
                        mock.patch.object(MODULE['os'], 'read', read):
                    self.assertEqual(receive(**boundary), b'aupup')
                delays = [call.args[-1] for call in poll.call_args_list]
                self.assertGreater(delays[1], .2)
                self.assertEqual(delays[2:], [.2, .2])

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


class PhysicalModifierCaseTests(unittest.TestCase):
    def test_only_intended_vectors_use_the_new_driver(self):
        case = MODULE['physical_keyboard_case']
        self.assertEqual(case('event-only-punctuation', 'ctrl+shift+comma'), ['51', 'ctrl-shift'])
        self.assertIsNone(case('event-only-punctuation', 'ctrl+comma'))
        self.assertIsNone(case('legacy', 'ctrl+shift+comma'))
        self.assertEqual(case('disambiguation-caps-lock'), ['caps-text', 'none'])
        self.assertEqual(case('event-only-caps-lock'), ['caps-punct', 'none'])
        self.assertEqual(case('alternate-only-functional-locks'), ['caps-alternate', 'none'])
        self.assertIsNone(case('alternate-only-functional-locks', 'F1'))


if __name__ == '__main__':
    unittest.main()
