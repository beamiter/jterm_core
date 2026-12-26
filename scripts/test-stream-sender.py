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

    def test_low_delay_av1_uses_one_rate_controller_and_keeps_audio_optional(self):
        for audio in (False, True):
            args = stream_media.encoder(Path("input.mp4"), (640, 360), 24, audio, True)
            params = dict(item.split("=") for item in args[args.index("-svtav1-params") + 1].split(":"))
            self.assertEqual(params["pred-struct"], "1")
            self.assertEqual(params["rc"], "2")
            self.assertEqual(int(params["tbr"]), 2400 if audio else 3500)
            self.assertLess(int(params["buf-initial-sz"]), int(params["buf-sz"]))
            self.assertNotIn("-maxrate", args)
            self.assertNotIn("-b:v", args)
            self.assertEqual("libopus" in args, audio)
        h264 = stream_media.encoder(Path("input.mp4"), (640, 360), 24, True, False)
        self.assertNotIn("-svtav1-params", h264)
        self.assertEqual(h264[h264.index("-maxrate") + 1], "4M")

    def test_small_av1_streams_preserve_detail_within_a_pixel_rate_budget(self):
        for size, fps, expected in (((320, 180), 24, "10"), ((240, 320), 30, "10"),
                                    ((320, 240), 31, "12"), ((640, 360), 24, "12")):
            for audio in (False, True):
                with self.subTest(size=size, fps=fps, audio=audio):
                    args = stream_media.encoder(Path("in"), size, fps, audio, True)
                    self.assertEqual(args[args.index("-preset") + 1], expected)
                    self.assertEqual(args[args.index("-g") + 1], str(fps))
                    self.assertIn("pred-struct=1", args[args.index("-svtav1-params") + 1].split(":"))
        h264 = stream_media.encoder(Path("in"), (320, 180), 24, True, False)
        self.assertEqual(h264[h264.index("-preset") + 1], "veryfast")

    def test_av1_rate_override_is_typed_and_keeps_one_rate_controller(self):
        for rate in (128, 2000, 2400, 3500):
            for audio in (False, True):
                args = stream_media.encoder(Path("input.mp4"), (640, 360), 24,
                                            audio, True, av1_kbps=rate)
                params = args[args.index("-svtav1-params") + 1].split(":")
                self.assertEqual([p for p in params if p.startswith("tbr=")], [f"tbr={rate}"])
                self.assertEqual("libopus" in args, audio)
        for av1, rate in ((False, 2400), (True, 127), (True, 3501), (True, "2000"), (True, 128.5)):
            with self.subTest(av1=av1, rate=rate), self.assertRaisesRegex(ValueError, "av1-kbps"):
                stream_media.encoder(Path("input.mp4"), (640, 360), 24, True, av1, av1_kbps=rate)

    def test_audio_track_and_mute_select_av1_target_before_first_packet(self):
        for mute, rate, requested in ((True, 3500, None), (False, 2400, None), (False, 3500, 3500)):
            output = io.BytesIO()
            with patch.object(stream_media, "probe", return_value=((640, 360), True)), \
                    patch.object(stream_media.subprocess, "Popen") as launch:
                enc = launch.return_value.__enter__.return_value
                enc.stdout.read1.side_effect = [b"first", b""]
                enc.wait.return_value = 0
                stream_media.play(Path(__file__), output, av1=True, mute=mute, av1_kbps=requested)
                args = launch.call_args.args[0]
                self.assertIn(f"tbr={rate}", args[args.index("-svtav1-params") + 1].split(":"))
                self.assertEqual("libopus" in args, not mute)
                self.assertTrue(output.getvalue())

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
