import argparse
from collections import Counter
from pathlib import Path
import json
import runpy
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).parent
panel = runpy.run_path(str(HERE / 'family-pixels.py'))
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


if __name__ == '__main__':
    unittest.main()
