import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest


DIRECTORY = Path(__file__).resolve().parent
FEEDBACK = runpy.run_path(str(DIRECTORY / 'presentation_feedback.py'))
EXTRACTOR = runpy.run_path(str(DIRECTORY / 'wayland-presentation-evidence.py'))


def trace(arguments='1, 2, 3, 0, 4, 5, 0'):
    return [
        'wp_presentation@7.clock_id(1)',
        '-> wp_presentation@7.feedback(wl_surface@9, new id wp_presentation_feedback@12)',
        '-> wl_surface@9.commit()',
        'wp_presentation_feedback@12.sync_output(wl_output@15)',
        f'wp_presentation_feedback@12.presented({arguments})',
    ]


class PresentationFeedbackTests(unittest.TestCase):
    def test_modern_libwayland_debug_hash_ids_match_legacy_trace(self):
        legacy = trace()
        modern = [f'[11:37:51.423053] {{Default Queue}} {line.replace("@", "#")}'
                  for line in legacy]
        self.assertEqual(EXTRACTOR['extract'](legacy), EXTRACTOR['extract'](modern))

    def test_unsigned_halves_and_zero_refresh_decode_exactly(self):
        result = FEEDBACK['decode_presented']([1, 2, 3, 0, 4, 5, 6])
        self.assertEqual(result, {
            'timestamp_ns': ((1 << 32) + 2) * 1_000_000_000 + 3,
            'refresh_ns': 0,
            'sequence': (4 << 32) + 5,
            'flags': 6,
        })
        maximum = FEEDBACK['decode_presented']([0xffffffff, 0xffffffff, 999999999,
                                               0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff])
        self.assertEqual(maximum['sequence'], (1 << 64) - 1)
        self.assertEqual(maximum['timestamp_ns'], (1 << 64) * 1_000_000_000 - 1)

    def test_hardware_timestamp_and_completion_are_both_required(self):
        for flags, expected in [(0, False), (1, False), (2, False), (4, False),
                                (6, True), (7, True), (8, False), (14, True), (0x16, True)]:
            with self.subTest(flags=flags):
                self.assertEqual(FEEDBACK['hardware_timing_reported'](flags), expected)
                row, = EXTRACTOR['extract'](trace(f'1, 2, 3, 0, 4, 5, {flags}'))
                self.assertEqual(row['hardware_timing_reported'], expected)
                self.assertEqual(row['hardware_clock'], bool(flags & 2))
                self.assertEqual(row['hardware_completion'], bool(flags & 4))
                self.assertIsNone(row['refresh_ns'])

    def test_wire_fields_reject_invalid_shape_ranges_and_numeric_types(self):
        for arguments in [None, '0,0,0,0,0,0,0', [], [0] * 6, [0] * 8]:
            with self.subTest(arguments=arguments), self.assertRaises(ValueError):
                FEEDBACK['decode_presented'](arguments)
        for index in range(7):
            for invalid in [-1, 1 << 32, True, 1.0, '1']:
                arguments = [0] * 7
                arguments[index] = invalid
                with self.subTest(index=index, invalid=invalid), self.assertRaises(ValueError):
                    FEEDBACK['decode_presented'](arguments)
        with self.assertRaisesRegex(ValueError, 'nanoseconds'):
            FEEDBACK['decode_presented']([0, 0, 1_000_000_000, 0, 0, 0, 0])
        for invalid in [-1, 1 << 32, True, 1.0, '6']:
            with self.subTest(flags=invalid), self.assertRaises(ValueError):
                FEEDBACK['hardware_timing_reported'](invalid)

    def test_extractor_preserves_owned_commit_output_and_reused_feedback(self):
        lines = trace() + [
            '-> wp_presentation@7.feedback(wl_surface@10, new id wp_presentation_feedback@12)',
            '-> wl_surface@10.commit()',
            'wp_presentation_feedback@12.discarded()',
        ]
        presented, discarded = EXTRACTOR['extract'](lines)
        self.assertEqual(presented['surface_id'], 9)
        self.assertEqual(presented['outputs'], [15])
        self.assertEqual(presented['commit'], 1)
        self.assertEqual(presented['clock_id'], 1)
        self.assertEqual(presented['status'], 'presented')
        self.assertEqual(discarded['surface_id'], 10)
        self.assertEqual(discarded['status'], 'discarded')
        self.assertEqual(discarded['outputs'], [])
        self.assertNotIn('timestamp_ns', discarded)
        self.assertNotIn('hardware_timing_reported', discarded)

    def test_extractor_rejects_malformed_feedback_instead_of_skipping(self):
        for arguments in ['0, 0, 0, 0, 0, 0', '0, 0, 0, 0, 0, 0, -1',
                          '0, 4294967296, 0, 0, 0, 0, 0', '0, 0, 1000000000, 0, 0, 0, 0',
                          '0, 0, 0, 0, 0, 0, 1.5']:
            with self.subTest(arguments=arguments), self.assertRaisesRegex(ValueError, 'line 5:'):
                EXTRACTOR['extract'](trace(arguments))
        with self.assertRaisesRegex(ValueError, 'no observed surface commit'):
            EXTRACTOR['extract']([trace()[1], trace()[-1]])
        with self.assertRaisesRegex(ValueError, 'no recorded feedback request'):
            EXTRACTOR['extract']([trace()[3]])
        with self.assertRaisesRegex(ValueError, 'duplicate live feedback'):
            EXTRACTOR['extract']([trace()[1], trace()[1]])

    def test_cli_keeps_surface_filter_and_serializable_quality(self):
        with tempfile.TemporaryDirectory() as temporary:
            recording = Path(temporary) / 'wayland.log'
            recording.write_text('\n'.join(trace('0, 20, 30, 0, 0, 1, 6')) + '\n')
            command = [sys.executable, str(DIRECTORY / 'wayland-presentation-evidence.py'),
                       str(recording), '--surface', '9']
            result = subprocess.run(command, capture_output=True, text=True, check=True)
            report = json.loads(result.stdout)
            self.assertEqual(report['presented_count'], 1)
            self.assertTrue(report['feedback'][0]['hardware_timing_reported'])
            self.assertIsNone(report['feedback'][0]['refresh_ns'])
            command[-1] = '10'
            filtered = json.loads(subprocess.run(command, capture_output=True, text=True,
                                                check=True).stdout)
            self.assertEqual(filtered['feedback'], [])


if __name__ == '__main__':
    unittest.main()
