"""Regression checks for receipt scope, failed trials and measurement parsing."""

import csv
import json
from pathlib import Path
import runpy
import signal
import sys
import tempfile
import unittest
from unittest import mock


MODULE = runpy.run_path(str(Path(__file__).with_name('engine-experiments.py')))
FLOOD = runpy.run_path(str(Path(__file__).with_name('flood-fixture.py')))


class ExperimentTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)

    def parser_csv(self, rows):
        path = self.directory / 'samples.csv'
        with path.open('w', newline='') as output:
            writer = csv.writer(output)
            writer.writerow(['corpus', 'profile', 'mode', 'chunk', 'bytes', 'sample',
                             'nanoseconds', 'events', 'rejections'])
            writer.writerows(rows)
        return path

    def test_empty_missing_negative_duplicate_and_rejected_samples_fail(self):
        valid = ['ascii', 'ember', 'bounded', 4096, 100, 0, 20, 1, 0]
        for rows in ([], [valid, valid], [[*valid[:6], -1, 1, 0]], [[*valid[:8], 1]]):
            with self.subTest(rows=rows):
                with self.assertRaises(ValueError):
                    MODULE['read_samples'](self.parser_csv(rows), 'E01')
        (self.directory / 'missing.csv').write_text('sample,nanoseconds\n0,20\n')
        with self.assertRaises(ValueError):
            MODULE['read_samples'](self.directory / 'missing.csv', 'E01')

    def test_quantiles_preserve_tail_and_zero_is_a_measured_value(self):
        rows = [['ascii', 'ember', 'bounded', 4096, 100, index, value, 1, 0]
                for index, value in enumerate([0] * 18 + [90, 100])]
        stats = MODULE['read_samples'](self.parser_csv(rows), 'E01')[0]['metrics']['nanoseconds']
        self.assertEqual(stats, dict(count=20, p50=0.0, p95=90, p99=100, minimum=0, maximum=100))

    def test_incomplete_successful_output_does_not_pass_protocol(self):
        path = self.parser_csv([['ascii', 'ember', 'bounded', 4096, 100, 0, 20, 1, 0]])
        with self.assertRaisesRegex(ValueError, 'workload coverage'):
            MODULE['read_samples'](path, 'E01', smoke=True)
        with self.assertRaisesRegex(ValueError, 'sample coverage'):
            MODULE['read_samples'](path, 'E01', smoke=False)

    def test_history_and_unicode_require_every_volume_workload_and_operation(self):
        for experiment in ['E05', 'E07']:
            if experiment == 'E05':
                dimensions = ['input_lines', 'corpus', 'operation']
                keys = [(volume, 'mixed_public', operation)
                        for volume in ['100', '1000', '10000']
                        for operation in MODULE['HISTORY_OPERATIONS']]
            else:
                dimensions = ['corpus', 'operation', 'rows', 'cols']
                keys = [(corpus, operation, '40', '120')
                        for corpus in MODULE['UNICODE_CORPORA']
                        for operation in MODULE['UNICODE_OPERATIONS']]
            rows = []
            for key in keys:
                count = (2 if key[2] == 'exact_soft_wrap_copy' else 1) if experiment == 'E05' else 2
                rows.extend([*key, index, 1000, 800] for index in range(count))
            path = self.directory / f'{experiment}.csv'
            with path.open('w', newline='') as output:
                writer = csv.writer(output)
                writer.writerow([*dimensions, 'sample', 'nanoseconds', 'thread_cpu_ns'])
                writer.writerows(rows)
            self.assertEqual(len(MODULE['read_samples'](path, experiment, smoke=True)), len(keys))
            with path.open('a') as output:
                # A duplicate execution row cannot be mistaken for an independent sample.
                output.write(','.join(map(str, rows[0])) + '\n')
            with self.assertRaisesRegex(ValueError, 'duplicate'):
                MODULE['read_samples'](path, experiment, smoke=True)

    def test_trial_units_are_retained_and_failed_trial_excluded_from_ratios(self):
        def trial(label, value, status='passed'):
            return dict(source=label, status=status, groups=[dict(
                dimensions=dict(corpus='ascii'), metrics=dict(nanoseconds=MODULE['summarize']([value])))])
        result = MODULE['compare_trials']([
            trial('baseline', 10), trial('baseline', 30), trial('candidate', 10),
            trial('candidate', 1000, 'failed')], ['baseline', 'candidate'])[0]
        self.assertEqual(result['sources']['baseline']['nanoseconds.p50']['count'], 2)
        self.assertEqual(result['sources']['candidate']['nanoseconds.p50']['count'], 1)
        self.assertEqual(result['candidate_over_baseline']['nanoseconds.p50'], .5)

    def assert_trial_output(self, result, expected):
        path = self.directory / 'samples.csv'
        self.assertEqual(path.read_bytes(), expected)
        self.assertGreater(result['child_max_rss_bytes'], 0)
        self.assertEqual(result['raw_sha256'], MODULE['sha256'](path))

    def test_exact_child_failure_keeps_raw_output(self):
        code = 'print("partial", flush=True); raise SystemExit(3)'
        result = MODULE['run_trial'](Path(sys.executable), ['-c', code], self.directory, 5)
        self.assertEqual(result['exit_code'], 3)
        self.assertFalse(result['timed_out'])
        self.assert_trial_output(result, b'partial\n')

    def test_exact_child_timeout_keeps_raw_output(self):
        # Interpreter startup can exceed a short deadline on a busy host.
        # Advance only the trial clock once the real child has flushed stdout.
        path = self.directory / 'samples.csv'

        real_time = MODULE['time']
        timeout = 5

        def trial_time():
            now = real_time.monotonic_ns()
            if path.exists() and path.stat().st_size:
                return now + timeout * 1_000_000_000
            return now

        clock = mock.Mock(wraps=real_time)
        clock.monotonic_ns.side_effect = trial_time
        code = 'import time; print("partial", flush=True); time.sleep(10)'
        with mock.patch.dict(MODULE['run_trial'].__globals__, {'time': clock}):
            result = MODULE['run_trial'](Path(sys.executable), ['-c', code], self.directory, timeout)
        self.assertEqual(result['exit_code'], -signal.SIGKILL)
        self.assertTrue(result['timed_out'])
        self.assert_trial_output(result, b'partial\n')

    def test_timeout_before_first_sample_retains_empty_output(self):
        code = 'import time; time.sleep(5)'
        result = MODULE['run_trial'](Path(sys.executable), ['-c', code], self.directory, .1)
        self.assertTrue(result['timed_out'])
        self.assertEqual(result['exit_code'], -signal.SIGKILL)
        self.assertGreaterEqual(result['wall_ns'], 100_000_000)
        self.assert_trial_output(result, b'')

    def test_catalog_has_all_eight_scoped_experiments_with_unrun_status(self):
        catalog = json.loads(Path(__file__).with_name('experiments.json').read_text())
        self.assertEqual([item['id'] for item in catalog['experiments']], [f'E{i:02d}' for i in range(1, 9)])
        self.assertEqual(catalog['default_execution_status'], 'not_run')
        for item in catalog['experiments']:
            self.assertTrue(item['scope'])
            self.assertTrue(item['preconditions'])
            self.assertTrue(item['correctness'])
            self.assertTrue(item['limitations'])
            self.assertEqual(item['target']['status'], 'proposed')

    def test_flood_report_is_visible_only_after_complete_serialization(self):
        report = self.directory / 'flood.json'
        result = {'schema': 'jterm-public-flood/1', 'status': 'completed'}

        def emit(*_):
            self.assertFalse(report.exists())
            self.assertEqual(len(list(self.directory.glob('.flood.json.*'))), 1)
            return result

        arguments = ['flood-fixture.py', '--workload', 'ascii', '--seconds', '.01', '--report', str(report)]
        with mock.patch.dict(FLOOD['main'].__globals__, {'emit': emit}), mock.patch.object(sys, 'argv', arguments):
            self.assertEqual(FLOOD['main'](), 0)
        self.assertEqual(json.loads(report.read_text()), result)
        self.assertEqual(list(self.directory.glob('.flood.json.*')), [])

    def test_flood_publication_preserves_a_concurrent_report(self):
        report = self.directory / 'flood.json'

        def emit(*_):
            report.write_text('another completed observation')
            return {'status': 'completed'}

        arguments = ['flood-fixture.py', '--workload', 'ascii', '--seconds', '.01', '--report', str(report)]
        with mock.patch.dict(FLOOD['main'].__globals__, {'emit': emit}), mock.patch.object(sys, 'argv', arguments):
            with self.assertRaises(FileExistsError):
                FLOOD['main']()
        self.assertEqual(report.read_text(), 'another completed observation')
        self.assertEqual(list(self.directory.glob('.flood.json.*')), [])

    def test_flood_preserves_public_unicode_payload_and_restores_fd_mode(self):
        with (self.directory / 'flood').open('wb') as output:
            import os
            before = os.get_blocking(output.fileno())
            report = FLOOD['emit'](output.fileno(), 'unicode', 50000, .01)
            self.assertEqual(os.get_blocking(output.fileno()), before)
        content = (self.directory / 'flood').read_bytes()
        unit = FLOOD['UNITS']['unicode']
        self.assertEqual(content, unit * (len(content) // len(unit)))
        self.assertEqual(report['bytes_written'], len(content))
        self.assertEqual(report['status'], 'completed')
        self.assertLessEqual(report['started_monotonic_ns'], report['finished_monotonic_ns'])
        self.assertEqual(report['elapsed_ns'], report['finished_monotonic_ns'] - report['started_monotonic_ns'])


if __name__ == '__main__':
    unittest.main()
