"""Checks for the visible video and SDL continuity probes."""
from pathlib import Path
import runpy
import tempfile
import unittest

import numpy as np
from PIL import Image

from stream_probe import frame_number, media_rectangle
from stream_pcm import pcm_activity


def scanline(n):
    rgb = 0xFA0000 if n // 24 % 2 == 0 else 0x0000FA
    return [rgb | (0x002800 if n & (1 << i) else 0) for i in range(12)]


class ProbeTest(unittest.TestCase):
    def test_all_identifiers(self):
        for n in range(4096):
            self.assertEqual(frame_number(scanline(n)), n)

    def test_mixed_or_obscured_picture(self):
        self.assertIsNone(frame_number(scanline(0)[:-1]))
        self.assertIsNone(frame_number([0xFFFFFF] * 12))
        self.assertIsNone(frame_number(scanline(7)[:6] + scanline(24)[6:]))
        self.assertIsNone(frame_number([0xFA0000 | (rgb & 0xFF00) for rgb in scanline(24)]))

    def test_chrome_is_separate_from_video(self):
        image = Image.new("RGB", (120, 90))
        image.paste("red", (2, 3, 15, 14))
        self.assertIsNone(media_rectangle(image, "red", 0))
        image.paste("red", (30, 19, 110, 74))
        self.assertEqual(media_rectangle(image, "red", 0), (30, 19, 109, 73))

    def test_later_marker_cannot_fill_a_missed_second(self):
        scripts = Path(__file__).resolve().parent
        meter = runpy.run_path(str(scripts / "native-media-smoke.py"))["FrameMeter"](5)
        with tempfile.TemporaryDirectory() as folder:
            audio = Path(folder) / "output.pcm"
            for n, at in [(0, 0), (12, .5), (None, .6), (72, 3), (24, 3.1), (119, 5), (120, 5.1)]:
                meter.observe(n, at, audio)
        self.assertEqual(sorted(meter.markers), [0, 3, 4])
        self.assertEqual(meter.report()["last_picture"], 119)
        self.assertEqual(meter.report()["max_gap_ms"], 2500)

    def test_exclude_padding_and_count_missing_intervals(self):
        with tempfile.TemporaryDirectory() as folder:
            sink = Path(folder) / "audio.pcm"
            sink.write_bytes(b"")
            self.assertEqual(pcm_activity(sink)["active_blocks"], 0)
            data = np.zeros((8, 4800, 2), dtype="<i2")
            data[[1, 2, 5], :, 0] = -32768
            data.tofile(sink)
            self.assertEqual(pcm_activity(sink), dict(
                active_blocks=3, seconds=0.8, block_ms=100, longest_gap_ms=200))


if __name__ == "__main__":
    unittest.main()
