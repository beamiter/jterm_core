"""Unit checks for SDL marker continuity without multimedia dependencies."""
import math
from pathlib import Path
import struct
import tempfile
import unittest

from stream_pcm import check_continuous_tone, check_markers


def window(hz):
    samples = [round(3000 * math.sin(math.tau * hz * i / 48000)) for i in range(2400)]
    return b"".join(struct.pack("<hh", x, x) for x in samples)


class Markers(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.file = Path(tmp.name) / "output.pcm"
        self.a = window(440)
        self.b = window(880)
        self.quiet = window(0)

    def test_complete_and_recovered(self):
        self.file.write_bytes(self.quiet + self.a * 20 + self.b * 16 + self.quiet)
        result = check_markers(self.file, 2)
        self.assertEqual(result["marker_ms"], [1000, 800])

    def test_constant_track_requires_both_source_and_output(self):
        self.file.write_bytes(self.a * 34)
        frames = dict(source=96000, output=81600, rate=48000)
        self.assertEqual(check_continuous_tone(self.file, 2, frames)["overlap_frames"], 14400)
        for invalid in (None, dict(frames, output=96000), dict(frames, source=81600),
                        dict(frames, output=71000), dict(frames, rate=44100)):
            with self.subTest(invalid=invalid), self.assertRaises(RuntimeError):
                check_continuous_tone(self.file, 2, invalid)
        for bad in (self.b, self.quiet):
            self.file.write_bytes(self.a * 16 + bad * 2 + self.a * 16)
            with self.assertRaises(RuntimeError):
                check_continuous_tone(self.file, 2, frames)

    def test_rejects_wrong_first_missing_repeated_gapped_and_truncated(self):
        a, b = self.a * 20, self.b * 20
        for data in (b + a, a, a + a, a + b + a, a + self.quiet + b, a + self.b * 10):
            with self.subTest(size=len(data)), self.assertRaises(RuntimeError):
                self.file.write_bytes(data)
                check_markers(self.file, 2)


if __name__ == "__main__":
    unittest.main()
