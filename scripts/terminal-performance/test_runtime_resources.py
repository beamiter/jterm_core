"""Resource evidence must retain scope, all capacity attempts and final release."""

import csv
from pathlib import Path
import runpy
import tempfile
import unittest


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


if __name__ == '__main__':
    unittest.main()
