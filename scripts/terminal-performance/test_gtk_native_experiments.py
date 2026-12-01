#!/usr/bin/env python3
"""Guard native DSR collection against observing a partially written report."""
import argparse
import fcntl
import io
import json
import os
from pathlib import Path
import runpy
import tempfile
import types
import unittest
from unittest import mock


class DsrPublicationTests(unittest.TestCase):
    def test_report_becomes_visible_only_after_the_writer_finishes(self):
        source = Path(os.environ.get('JTERM_GTK_RUNNER_SOURCE', str(Path(__file__).with_name('gtk-native-experiments.py'))))
        runner = runpy.run_path(str(source))
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            (output / 'host-pid').write_text('123')
            (output / 'begin').touch()
            (output / 'trial-observed').touch()
            payload = json.dumps({'status': 'ok', 'samples': list(range(10000))})

            def measurement():
                arguments = runner['sys'].argv
                destination = Path(arguments[arguments.index('--output') + 1])
                with destination.open('w') as report:
                    report.write(payload[:17])
                    report.flush()
                    self.assertFalse((output / 'measurement.json').exists())
                    report.write(payload[17:])

            arguments = argparse.Namespace(output=output, app='anvil', samples=1000,
                                           source_revision='a' * 40, binary_sha256='b' * 64)
            stdout = types.SimpleNamespace(buffer=io.BytesIO())
            with mock.patch.object(runner['runpy'], 'run_path', return_value={'WORKLOAD': b'public', 'main': measurement}), \
                    mock.patch.object(runner['termios'], 'tcgetattr', return_value=[]), \
                    mock.patch.object(runner['termios'], 'tcsetattr'), \
                    mock.patch.object(runner['tty'], 'setraw'), \
                    mock.patch.object(runner['sys'], 'stdout', stdout), \
                    mock.patch.object(runner['sys'], 'argv', []):
                runner['dsr_witness'](arguments)
            self.assertEqual((output / 'measurement.json').read_text(), payload)
            self.assertFalse((output / 'measurement.pending.json').exists())


class MatrixRecoveryTests(unittest.TestCase):
    def setUp(self):
        self.runner = runpy.run_path(str(Path(__file__).with_name('gtk-native-experiments.py')))

    def test_second_controller_cannot_mutate_live_matrix(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with (root / '.matrix.lock').open('a') as owner:
                fcntl.flock(owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
                args = argparse.Namespace(output=root, venv=root, python_root=root, baseline=root, candidate=root)
                with self.assertRaisesRegex(ValueError, 'live matrix operator'):
                    self.runner['matrix'](args)
            self.assertFalse((root / 'matrix.json').exists())

    def test_resume_imports_exited_trial_once_and_revalidates_raw_files(self):
        finish = self.runner['finish_active']
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            trial = output / '00-none-candidate-attempt-0'
            trial.mkdir()
            expected = {'probe': 'dsr', 'binary_sha256': 'a' * 64}
            (trial / 'trial.json').write_text(json.dumps(dict(expected, status='passed')))
            (trial / 'measurement.json').write_text('{"status":"ok","samples":[1]}')
            active = {'id': '00-none-candidate', 'attempt': 0, 'directory': str(trial),
                      'container_name': 'jterm-bench-test', 'container_id': 'container1',
                      'expected_trial': expected}
            record = {'active': active, 'inputs': {'probe': 'dsr'}, 'trials': []}
            exited = {'Id': 'container1', 'State': {'Status': 'exited', 'ExitCode': 0}}
            with mock.patch.dict(finish.__globals__, {'container_state': mock.Mock(return_value=exited)}), \
                    mock.patch.object(self.runner['subprocess'], 'run') as docker:
                self.assertEqual(finish(output / 'matrix.json', record, output)['status'], 'passed')
                self.assertEqual([call.args[0] for call in docker.call_args_list],
                                 [['docker', 'logs', 'container1'], ['docker', 'rm', 'container1']])
            self.assertNotIn('active', record)
            self.assertNotIn('cleanup', record)
            self.assertEqual(self.runner['completed_trials'](record), {'00-none-candidate'})
            (trial / 'measurement.json').write_text('{"status":"ok","samples":[2]}')
            with self.assertRaisesRegex(ValueError, 'recorded artifacts changed'):
                self.runner['completed_trials'](record)

    def test_resume_waits_for_exact_running_container(self):
        finish = self.runner['finish_active']
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            active = {'id': 'trial', 'attempt': 0, 'directory': str(output / 'trial'),
                      'container_name': 'jterm-bench-test', 'expected_trial': {}}
            record = {'active': active, 'trials': []}
            def observe(status, exit_code=0):
                return {'Id': 'container1', 'State': {'Status': status, 'ExitCode': exit_code}}
            with mock.patch.dict(finish.__globals__, {'container_state': mock.Mock(side_effect=[
                observe('running'), observe('exited', 9), observe('exited', 9),
            ])}), mock.patch.object(self.runner['subprocess'], 'run') as docker:
                self.assertEqual(finish(output / 'matrix.json', record, output)['exit_code'], 9)
                self.assertEqual(docker.call_args_list[0].args[0], ['docker', 'wait', 'container1'])
                self.assertEqual(len(docker.call_args_list), 3)


if __name__ == '__main__':
    unittest.main()
