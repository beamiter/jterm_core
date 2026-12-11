import array
from pathlib import Path
import runpy
import tempfile
import unittest

MODULE = runpy.run_path(str(Path(__file__).with_name('wayland_shm_pixels.py')))


class ShmPixelsTests(unittest.TestCase):
    def test_snapshot_must_match_commit_and_attached_buffer(self):
        lines = ['-> wl_surface#9.attach(wl_buffer#7, 0, 0)',
                 'JTERM_SHM_FRAME surface=9 commit=1 buffer=7 width=2 height=2 stride=8 format=0',
                 '-> wl_surface#9.commit()']
        frame = MODULE['frames'](lines)[(9, 1)]
        self.assertEqual(frame['commit_line'], 3)
        with self.assertRaisesRegex(ValueError, 'ordinal and attached buffer'):
            MODULE['frames']([line.replace('buffer=7', 'buffer=8') for line in lines])
        with self.assertRaisesRegex(ValueError, 'ordinal and attached buffer'):
            MODULE['frames']([line.replace('commit=1', 'commit=2') for line in lines])

    def test_padding_is_not_counted_as_visible_pixels(self):
        with tempfile.TemporaryDirectory() as temporary:
            frame = dict(surface=9, commit=1, buffer=7, width=2, height=2,
                         stride=12, format=0, audit_line=2)
            target = 0xff112233
            data = array.array('I', [target, target, target, target, 0xff000000, target])
            path = Path(temporary) / 'surface-9-commit-1.bgra'
            path.write_bytes(data.tobytes())
            result = MODULE['color_evidence'](temporary, frame, [17, 34, 51])
            self.assertEqual(result['matching_opaque_pixels'], 3)
            self.assertFalse(result['solid_rectangle'])
            self.assertEqual(result['matching_bounds'], [0, 0, 1, 1])

    def test_missing_or_short_snapshot_cannot_attest_pixels(self):
        with tempfile.TemporaryDirectory() as temporary:
            frame = dict(surface=9, commit=1, buffer=7, width=2, height=2,
                         stride=8, format=0, audit_line=2)
            path = Path(temporary) / 'surface-9-commit-1.bgra'
            path.write_bytes(b'\0' * 4)
            with self.assertRaisesRegex(ValueError, 'snapshot size differs'):
                MODULE['color_evidence'](temporary, frame, [17, 34, 51])


if __name__ == '__main__':
    unittest.main()
