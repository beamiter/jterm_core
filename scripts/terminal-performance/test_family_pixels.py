import argparse
from collections import Counter
from pathlib import Path
import json
import os
import runpy
import struct
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

HERE = Path(__file__).parent
panel = runpy.run_path(str(HERE / 'family-pixels.py'))
pixel = runpy.run_path(str(HERE / 'terminal-key-to-pixel.py'))
replay = runpy.run_path(str(HERE / 'paired-replay.py'))


class FamilyPanel(unittest.TestCase):
    def test_rotates_and_reverses_without_skipping_apps(self):
        names = ['anvil.old', 'anvil.new', 'ember', 'forge', 'aether', 'frost']
        trials = [panel['order'](names, n) for n in range(2 * len(names))]
        self.assertEqual(Counter(t[0] for t in trials), Counter({k: 2 for k in names}))
        for a, b in zip(trials[::2], trials[1::2]):
            self.assertEqual(a, b[::-1])
            self.assertCountEqual(a, names)

    def test_slow_resize_ack_does_not_repeat_the_full_adjustment(self):
        native = panel['NATIVE']
        now = 0.0
        with tempfile.TemporaryDirectory() as tmp:
            grid = Path(tmp) / 'pixel-grid'
            grid.write_text('[80, 30]')

            def advance(seconds):
                nonlocal now
                now += seconds
                if now >= 3:
                    grid.write_text('[120, 40]')

            with (patch.object(native['time'], 'monotonic', side_effect=lambda: now),
                  patch.object(native['time'], 'sleep', side_effect=advance),
                  patch.object(native['subprocess'], 'check_output',
                               return_value='WIDTH=1024\nHEIGHT=720\n'),
                  patch.object(native['subprocess'], 'run') as resize):
                _, adjustments = native['calibrate']('1', grid, 5, False, wait_for_pty=True)
                resize.assert_called_once()
                self.assertEqual(len(adjustments), 1)

    def test_rejects_invalid_labels(self):
        for label in ['anvil/../../x', '..', 'other', 'frost.', 'ember..base']:
            with self.assertRaises(argparse.ArgumentTypeError):
                panel['target'](label + '=/bin/sh')

    def test_failed_wrong_binary_or_incomplete_does_not_contribute(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            plan = [('a', 'ember', '1'), ('b', 'forge', '2'), ('c', 'forge.new', '1')]
            for name, _, _ in plan:
                sub = path / name
                sub.mkdir()
                if name != 'a':
                    (sub / 'done').touch()
                (sub / 'measurement.json').write_text(json.dumps({
                    'status': 'ok', 'expected_executable_sha256': '1', 'p95_ms': 4,
                    'median_ms': 3, 'p99_ms': 4, 'elapsed_ns': [3000000],
                    'stage_timing': [{'key_injected_ns': 7, 'pty_key_read_ns': 2000007}]}))
            rows = panel['summary'](path, plan)
            self.assertEqual([r['status'] for r in rows], ['incomplete', 'incomplete', 'ok'])
            self.assertNotIn('median_ms', rows[0])
            self.assertNotIn('median_ms', rows[1])
            self.assertEqual(rows[2]['median_pty_ms'], 2)

    def test_replay_aggregates_only_timed_stages(self):
        result = replay['trial'](['printf', 'a,0,10,20,30,40,5,700\nb,0,11,21,31,41,1,90\n'],
                                 [('a', 0), ('b', 0)])
        self.assertEqual(result['packets'], 2)
        self.assertEqual(result['ns'], [21, 41, 61, 81])
        self.assertEqual(result['total_ms'], 204 / 1e6)

    def test_replay_rejects_missing_or_duplicated_packets_and_empty_witness(self):
        packet = 'a,0,10,20,30,40,5,700\n'
        for contents in (packet, packet + packet, packet.replace('10', '-10')):
            with self.assertRaises(ValueError):
                replay['trial'](['printf', contents], [('a', 0), ('a', 1)])
        with self.assertRaises(ValueError):
            replay['verified'](['true'])

    def test_aether_uses_a_private_profile_and_passes_literal_arguments(self):
        with tempfile.TemporaryDirectory() as tmp:
            env = {'HOME': tmp, 'XDG_CONFIG_HOME': tmp}
            cmd = panel['launch']('aether', '/app', Path(tmp), env, ['test', 'two words'])
            self.assertEqual(cmd[-3:], ['--execute', 'test', 'two words'])
            self.assertEqual(env['AETHER_AGENT_WORKSPACE'], '0')
            settings = json.loads((Path(tmp) / 'aether/workbench.json').read_text())
            self.assertFalse(settings['organism']['enabled'])


class PixelDeadlineTests(unittest.TestCase):
    def test_deadline_precedes_acceptance_even_for_a_matching_read(self):
        with patch('time.perf_counter_ns', side_effect=[2_000_000_009, 2_000_000_010]):
            self.assertEqual(pixel['wait_for_pixel'](lambda: 2, 1, 2, 10, 0), 2_000_000_009)
            with self.assertRaises(pixel['PixelDeadline']) as caught:
                pixel['wait_for_pixel'](lambda: 2, 1, 2, 10, 0)
        failure = caught.exception.record
        self.assertTrue(failure['warmup'])
        self.assertTrue(failure['matched_at_timeout'])
        self.assertEqual(failure['deadline_ns'], failure['late_seen_ns'])
        self.assertEqual(failure['longest_gap_ns'], 2_000_000_000)

    def test_late_match_does_not_overwrite_deadline_or_observation_gap(self):
        stamps = [30, 500, 2_010_000_000, 2_010_000_001, 2_050_000_000]
        with (patch('time.perf_counter_ns', side_effect=stamps), patch('time.sleep'),
              self.assertRaises(pixel['PixelDeadline']) as caught):
            pixel['wait_for_pixel'](Mock(side_effect=[1, 3, 3, 2]), 1, 2, 10, 5)
        failure = caught.exception.record
        self.assertFalse(failure['warmup'])
        self.assertFalse(failure['matched_at_timeout'])
        self.assertEqual(failure['last_change_ns'], 500)
        self.assertEqual(failure['polls'], 3)
        self.assertEqual(failure['longest_gap_ns'], stamps[2] - stamps[1])
        self.assertEqual((failure['gap_start_ns'], failure['gap_end_ns']), (stamps[1], stamps[2]))
        self.assertEqual(failure['final_change_ns'], failure['late_seen_ns'])
        self.assertEqual(failure['late_seen_ns'], stamps[-1])

    def test_foreground_witness_publishes_to_memory_until_the_batch_ends(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            (folder / 'pixel-complete').touch()
            calls = []

            def read(fd, size):
                self.assertEqual((fd, size), (0, 1))
                self.assertFalse((folder / 'pixel-stages.json').exists())
                calls.append((folder / 'pixel-stages.bin').read_bytes())
                return b'x'

            with (patch('termios.tcgetattr'), patch('termios.tcsetattr'), patch('tty.setraw'),
                  patch('os.tcgetpgrp', return_value=os.getpgrp()),
                  patch('os.get_terminal_size', return_value=pixel['GRID']),
                  patch('os.read', side_effect=read), patch('select.select', return_value=([0], [], [])),
                  patch('time.perf_counter_ns', side_effect=range(1, 20)), patch('sys.stdout')):
                pixel['inside_terminal'](folder, 1, True)
            self.assertEqual(len(calls), 6)
            self.assertEqual(calls[0], bytes(6 * 24))
            self.assertEqual(struct.unpack_from('=3Q', calls[1]), (2, 3, 4))
            stages = json.loads((folder / 'pixel-stages.json').read_text())
            self.assertEqual(stages[-1], dict(zip(pixel['PTY_FIELDS'], (17, 18, 19))))
            self.assertEqual(set(stages[0]), set(pixel['PTY_FIELDS']))

    def test_diagnostic_never_joins_stale_partial_or_cross_clock_stamps(self):
        with tempfile.TemporaryDirectory() as tmp, patch('time.perf_counter_ns', return_value=500):
            folder = Path(tmp)
            ready = pixel['settings'](1, True)
            (folder / 'pixel-ready').write_text(json.dumps(ready))
            record = dict(index=5, key_injected_ns=100, late_seen_ns=None)
            with pixel['stage_buffer'](folder, 1) as shared:
                struct.pack_into('=3Q', shared, 4 * 24, 10, 20, 30)
                for timestamps, status in (
                    ((0, 0, 0), 'not_read'), ((100, 0, 0), 'read'),
                    ((100, 110, 0), 'write_started'), ((100, 110, 120), 'flushed'),
                    ((100, 0, 120), 'invalid_timestamps'), ((100, 200, 120), 'invalid_timestamps'),
                    ((99, 110, 120), 'invalid_timestamps'), ((100, 110, 501), 'invalid_timestamps'),
                ):
                    struct.pack_into('=3Q', shared, 5 * 24, *timestamps)
                    stage = pixel['failure_stages'](folder, 1, record)
                    self.assertTrue(stage['clock_verified'])
                    self.assertEqual(stage['status'], status)
                    if status in ('invalid_timestamps', 'not_read'):
                        self.assertNotIn('pty_key_read_ns', stage)
                struct.pack_into('=3Q', shared, 5 * 24, 100, 110, 120)
                record['late_seen_ns'] = 105
                self.assertEqual(pixel['failure_stages'](folder, 1, record)['status'], 'invalid_timestamps')
                for field in ('boot_id', 'implementation', 'time_namespace'):
                    changed = pixel['settings'](1, True)
                    metadata = changed if field == 'time_namespace' else changed['clock_identity']
                    metadata[field] = 'different'
                    (folder / 'pixel-ready').write_text(json.dumps(changed))
                    stage = pixel['failure_stages'](folder, 1, record)
                    self.assertFalse(stage['clock_verified'])
                    self.assertNotIn('pty_key_read_ns', stage)

    def test_observer_and_summary_keep_failure_without_success_marker(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            folder = root / 'trial'
            folder.mkdir()
            receipt = folder / 'measurement.json'
            digest = 'a' * 64
            args = ['observer', 'measure', str(folder), '--samples', '1', '--stage-timing',
                    '--host-pid', '1', '--window-id', '2', '--binary-sha256', digest,
                    '--output', str(receipt)]
            (folder / 'pixel-ready').write_text(json.dumps(pixel['settings'](1, True)))
            with pixel['stage_buffer'](folder, 1) as shared:
                struct.pack_into('=3Q', shared, 5 * 24, 100, 110, 120)

            def timeout(*args):
                with patch('time.perf_counter_ns', side_effect=[2_000_000_100, 7_000_000_100]):
                    pixel['wait_for_pixel'](lambda: 1, 1, 2, 90, 5)

            identity = dict(process_identity=lambda pid: dict(executable_sha256=digest))
            with (patch.object(sys, 'argv', args), patch('runpy.run_path', return_value=identity),
                  patch.dict(pixel['main'].__globals__, measure_pixels=timeout)):
                self.assertEqual(pixel['main'](), 1)
            failed = json.loads(receipt.read_text())
            self.assertEqual(failed['status'], 'failed')
            self.assertIsNone(failed['failure']['late_seen_ns'])
            self.assertIsNone(failed['failure']['last_change_ns'])
            self.assertEqual(failed['failure']['pty']['pty_output_flushed_ns'], 120)
            for marker in (False, True):
                if marker:
                    (folder / 'done').touch()
                    receipt.write_text(json.dumps(dict(failed, status='ok')))
                row, = panel['summary'](root, [('trial', 'ember', digest)])
                self.assertEqual(row['status'], 'failed')
                self.assertEqual(row['failure'], failed['failure'])
                self.assertNotIn('median_ms', row)
                self.assertNotIn('samples', row)
            receipt.write_text('{')
            row, = panel['summary'](root, [('trial', 'ember', digest)])
            self.assertEqual(row['status'], 'incomplete')


if __name__ == '__main__':
    unittest.main()
