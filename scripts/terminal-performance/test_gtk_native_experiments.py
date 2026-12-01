#!/usr/bin/env python3
"""Guard native DSR collection against observing a partially written report."""
import argparse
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


if __name__ == '__main__':
    unittest.main()
