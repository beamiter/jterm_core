"""Check arguments and raw evidence with simulated peers, without a display."""
import json
import math
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).with_name('libvte-unicode-compare.py')
MODULE = runpy.run_path(str(SCRIPT))


class ProfileTests(unittest.TestCase):
    def test_history_budget_counts_the_live_screen_once(self):
        limits = MODULE['history_arguments']
        for vte, saved in [(0, 0), (39, 0), (40, 0), (64, 24), (1024, 984)]:
            self.assertEqual(limits(vte, 'vte'), {'jterm': saved, 'libvte': vte})
            self.assertEqual(limits(vte, 'default'), {'jterm': vte, 'libvte': vte})
        paired = {'jterm': 64, 'libvte': 104}
        self.assertEqual(limits(paired, 'vte'), paired)

    def simulate(self, *options, inject_differences=False):
        workloads = MODULE['workloads']()
        calls = []

        def run(command, **kwargs):
            binary, path, repeats, limit, *flags = command
            engine, name = Path(binary).name, Path(path).name
            calls.append((name, engine, int(limit), flags))
            payload = workloads[name][0]
            self.assertEqual(Path(path).read_bytes(), payload)
            self.assertEqual(int(repeats), 1 if name.startswith('cursor-') else math.ceil(1048576 / len(payload)))
            if inject_differences and engine == 'jterm' and name == 'long-emoji-cluster-redraw':
                return subprocess.CompletedProcess(command, 2, '', 'UNSUPPORTED 31\n')
            # One older saved row, followed by exactly the same live content.
            history = int(inject_differences and engine == 'libvte' and name == 'retained-cjk')
            data = [f'M 100 NA 0 1 {history} 120 40']
            data += [f'R {i} 58' for i in range(40 + history)]
            data += [f'H {i} 0 58' for i in range(40 + history)]
            return subprocess.CompletedProcess(command, 0, '\n'.join(data), '')

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            output = root / 'report.json'
            for engine in ('jterm', 'libvte'):
                (root / engine).touch()
            argv = [str(SCRIPT), '--jterm', str(root / 'jterm'), '--libvte', str(root / 'libvte'),
                    '--cpu', '0', '--mib', '1', '--trials', '2', '--output', str(output), *options]
            with (
                patch.object(sys, 'argv', argv),
                patch.object(os, 'sched_getaffinity', return_value={0}),
                patch.object(os, 'sched_setaffinity'),
                patch('platform.platform', return_value='mock peers'),
                patch.object(subprocess, 'run', side_effect=run),
            ):
                code = MODULE['main']()
            return code, json.loads(output.read_text()), calls

    def test_only_native_profile_and_requested_limits_change(self):
        original, default, before = self.simulate()
        selected, vte, after = self.simulate('--profile', 'vte')
        self.assertEqual((original, selected), (0, 0))
        self.assertEqual((default['profile'], vte['profile']), ('default', 'vte'))
        self.assertEqual(len(default['workloads']), 20)
        self.assertEqual(len(before), 20 * 2 * 2)
        self.assertEqual(len(after), len(before))
        for old, new in zip(before, after):
            name, engine, limit, flags = old
            self.assertEqual(flags, [])
            self.assertEqual(old[:2], new[:2])
            self.assertEqual(new[3], ['--profile', 'vte'] if engine == 'jterm' else [])
            left, right = (r['workloads'][name] for r in (default, vte))
            self.assertEqual(limit, left['history_limit_arguments'][engine])
            self.assertEqual(new[2], right['history_limit_arguments'][engine])
            if engine == 'libvte':
                self.assertEqual(limit, new[2])
            else:
                self.assertEqual(new[2], max(0, left['history_limit_arguments']['libvte'] - 40))
            for key in ('payload_hex', 'payload_sha256', 'repeats', 'measured_bytes', 'states', 'comparison'):
                self.assertEqual(left[key], right[key])

    def test_history_mismatch_and_unsupported_remain_failures(self):
        code, report, _ = self.simulate('--profile', 'vte', inject_differences=True)
        self.assertEqual((code, report['status']), (1, 'differences'))
        history = report['workloads']['retained-cjk']
        for key in ('history_rows_equal', 'row_text_equal', 'nonblank_column_heads_equal', 'fully_equal'):
            self.assertFalse(history['comparison'][key])
        self.assertEqual(len(history['states']['libvte']['row_text']), 41)
        negative = report['workloads']['long-emoji-cluster-redraw']
        self.assertFalse(negative['comparison']['fully_equal'])
        self.assertEqual(negative['negative_receipts']['jterm']['unsupported_count'], 31)


if __name__ == '__main__':
    unittest.main()
