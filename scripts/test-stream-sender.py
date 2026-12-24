"""Sender tests without external codecs."""
import io
from pathlib import Path
import unittest
from unittest.mock import MagicMock, patch

import stream_media


class SenderTest(unittest.TestCase):
    def send(self, body, output):
        encoder = MagicMock()
        encoder.__enter__.return_value = encoder
        encoder.wait.return_value = 0
        encoder.stdout.read1.side_effect = body
        with patch.object(stream_media, "probe", return_value=((320, 180), True)), \
                patch.object(stream_media.subprocess, "Popen", return_value=encoder), \
                patch.object(stream_media.secrets, "randbits", return_value=1):
            stream_media.play(Path(__file__), output)

    def test_no_placement_for_failed_encoder(self):
        output = io.BytesIO()
        with self.assertRaisesRegex(ValueError, "no stream"):
            self.send([b""], output)
        self.assertEqual(output.getvalue(), b"")

    def test_first_bytes_before_placement_and_single_eof(self):
        output = io.BytesIO()

        def body():
            self.assertEqual(output.getvalue(), b"")
            yield b"first"
            self.assertIn(b"\033", output.getvalue())
            yield b"next"
            yield b""

        self.send(body(), output)
        prefix = stream_media.MAGIC + (1).to_bytes(8, "big")
        expected = b"".join(stream_media.packet(prefix + seq.to_bytes(4, "big") + part)
                            for seq, part in enumerate([b"\x01\x40\x00\xb4\x18\x01",
                                                        b"first", b"next", b""]))
        self.assertEqual(output.getvalue(), expected)


if __name__ == "__main__":
    unittest.main()
