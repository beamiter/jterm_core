"""Unit checks for SDL marker continuity without multimedia dependencies."""
import math
from pathlib import Path
import struct
import tempfile
import unittest

from stream_pcm import check_markers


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

    def test_rejects_wrong_first_missing_repeated_gapped_and_truncated(self):
        a, b = self.a * 20, self.b * 20
        for data in (b + a, a, a + a, a + b + a, a + self.quiet + b, a + self.b * 10):
            with self.subTest(size=len(data)), self.assertRaises(RuntimeError):
                self.file.write_bytes(data)
                check_markers(self.file, 2)


if __name__ == "__main__":
    unittest.main()
