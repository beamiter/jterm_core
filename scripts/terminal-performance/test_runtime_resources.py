"""Resource evidence must retain scope, all capacity attempts and final release."""

import csv
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch


MODULE = runpy.run_path(str(Path(__file__).with_name('runtime-resources.py')))
FIELDS = ('sample elapsed_ns requested_sessions active_sessions capacity_refusals phase '
          'probe_threads probe_fds probe_rss_bytes probe_pss_bytes fixture_rss_sum_bytes '
          'fixture_pss_sum_bytes wakes_total read_bytes history_current_bytes history_peak_bytes '
          'frames_current_bytes frames_peak_bytes input_current_bytes input_peak_bytes '
          'borrowed_frames borrowed_delivery_bytes deferred_frames recovered_frames lifecycle_completed').split()


class ResourceReceiptTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.path = Path(self.temporary.name) / 'resources.csv'

    def rows(self):
        records = []
        elapsed = 0

        def record(requested, phase, active=0, lifecycle=0):
            nonlocal elapsed
            value = dict.fromkeys(FIELDS, 0)
            value.update(sample=len(records), elapsed_ns=elapsed, requested_sessions=requested,
                         active_sessions=active, capacity_refusals=max(0, requested - 32), phase=phase,
                         probe_threads=2 + active, probe_fds=4 + active * 6,
                         probe_rss_bytes=4096, probe_pss_bytes=2048, lifecycle_completed=lifecycle)
            records.append(value)
            return value

        record(0, 'baseline')
        for requested in [1, 4, 16, 64]:
            active = min(requested, 32)
            for phase in ['idle', 'flood_borrowed']:
                record(requested, phase + '_start', active)
                elapsed += 60_000_000_000
                record(requested, phase + '_done', active)
            value = record(requested, 'released_recovered', active)
            value.update(deferred_frames=active, recovered_frames=active)
            record(requested, 'closed')
        record(1, 'lifecycle_closed', lifecycle=100)
        return records

    def write(self, rows):
        with self.path.open('w', newline='') as output:
            writer = csv.DictWriter(output, fieldnames=FIELDS)
            writer.writeheader()
            writer.writerows(rows)

    def validate(self):
        return MODULE['validate_samples'](self.path, 60, 100, 0, False)

    def test_complete_protocol_preserves_refusals_and_durations(self):
        self.write(self.rows())
        summary = self.validate()
        self.assertEqual(summary['lifecycle_completed'], 100)
        self.assertEqual(summary['phase_durations_ns']['64']['flood_borrowed'], 60_000_000_000)
        self.assertEqual(summary['baseline_probe_threads'], 2)
        self.assertEqual(summary['baseline_probe_fds'], 4)

    def test_partial_duration_capacity_and_recovery_claims_fail(self):
        for kind in ['duration', 'capacity', 'recovery', 'lifecycle']:
            rows = self.rows()
            if kind == 'duration':
                next(row for row in rows if row['phase'] == 'idle_done')['elapsed_ns'] = 1
            elif kind == 'capacity':
                next(row for row in rows if row['requested_sessions'] == 64)['active_sessions'] = 64
            elif kind == 'recovery':
                next(row for row in rows if row['phase'] == 'released_recovered')['recovered_frames'] = 0
            else:
                rows[-1]['lifecycle_completed'] = 99
            self.write(rows)
            with self.subTest(kind=kind), self.assertRaises(ValueError):
                self.validate()

    def test_charge_descriptor_thread_and_memory_scope_errors_fail(self):
        for field, value in [('history_current_bytes', 1), ('frames_current_bytes', 1),
                             ('input_current_bytes', 1), ('probe_fds', 5), ('probe_threads', 3),
                             ('probe_pss_bytes', 8192)]:
            rows = self.rows()
            next(row for row in rows if row['phase'] == 'closed')[field] = value
            self.write(rows)
            with self.subTest(field=field), self.assertRaises(ValueError):
                self.validate()

    def test_resume_reuses_only_exact_binary_source_protocol_and_observed_success(self):
        self.write(self.rows())
        previous = self.path.parent / 'previous.json'
        directory = self.path.parent / 'trial-00'
        directory.mkdir()
        raw = directory / 'samples.csv'
        raw.write_bytes(self.path.read_bytes())
        binary = self.path.parent / 'probe'
        binary.write_bytes(b'exact binary')
        identity = dict(commit='a' * 40, source_tree_sha256='b' * 64)
        protocol = dict(seconds_per_state=60, lifecycle_per_trial=100, soak_seconds=0,
                        soak_only=False, requested_sessions=[1, 4, 16, 64], capacity=32)
        receipt = dict(source=dict(**identity, binary=str(binary), binary_sha256=MODULE['sha256'](binary),
                                   binary_source_verified=True), protocol=protocol,
                       trials=[dict(trial=0, status='passed', exit_code=0, timed_out=False,
                                    raw_sha256=MODULE['sha256'](raw)),
                               dict(trial=1, status='running')])
        previous.write_text(json.dumps(receipt))
        with patch.dict(MODULE['HELPERS'], source_identity=lambda source: identity):
            actual, _, completed = MODULE['reuse_execution'](previous, self.path.parent, protocol)
            self.assertEqual(actual, binary)
            self.assertEqual(len(completed), 1)
            with self.assertRaisesRegex(ValueError, 'protocol differs'):
                MODULE['reuse_execution'](previous, self.path.parent, dict(protocol, seconds_per_state=59))
            binary.write_bytes(b'changed executable')
            with self.assertRaisesRegex(ValueError, 'binary differs'):
                MODULE['reuse_execution'](previous, self.path.parent, protocol)
            binary.write_bytes(b'exact binary')
            resumed = self.path.parent / 'resumed.json'
            resumed.write_text(json.dumps(dict(source=receipt['source'], protocol=protocol, trials=[],
                                                resumed_from=dict(report=str(previous),
                                                                  report_sha256=MODULE['sha256'](previous)))))
            _, _, carried = MODULE['reuse_execution'](resumed, self.path.parent, protocol)
            self.assertEqual(len(carried), 1)
            receipt['trials'][0]['exit_code'] = 143
            previous.write_text(json.dumps(receipt))
            with self.assertRaisesRegex(ValueError, 'observed successful exit'):
                MODULE['reuse_execution'](previous, self.path.parent, protocol)
            with self.assertRaisesRegex(ValueError, 'linked resume report changed'):
                MODULE['reuse_execution'](resumed, self.path.parent, protocol)


if __name__ == '__main__':
    unittest.main()
