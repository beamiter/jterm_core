"""Sender tests without external codecs."""
import array
import io
import json
from pathlib import Path
import subprocess
import unittest
from unittest.mock import MagicMock, call, patch

import inline_media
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

    def test_short_writes_and_interruptions_preserve_every_envelope(self):
        class ShortWriter(io.BytesIO):
            interrupt = True

            def write(self, data):
                if self.interrupt:
                    self.interrupt = False
                    raise InterruptedError()
                return super().write(data[:13])

        parts = [b"first", bytes(range(256)) * 128, b""]
        expected = io.BytesIO()
        self.send(parts, expected)
        actual = ShortWriter()
        self.send(parts, actual)
        self.assertEqual(actual.getvalue(), expected.getvalue())

    def test_file_writer_keeps_padding_only_at_the_end_of_one_osc(self):
        block = 3 * 16384
        data = bytes(range(256)) * 400
        for size in (1, 2, 3, block - 1, block, block + 1, 2 * block + 2):
            with self.subTest(size=size):
                output = io.BytesIO()
                inline_media.write_file(output, data[:size], 23, 8, True)
                self.assertEqual(output.getvalue(), inline_media.packet(data[:size], 23, 8, True) + b"\r\n")
        for invalid in (b"", bytes(inline_media.MAX_FILE + 1)):
            output = io.BytesIO()
            with self.assertRaises(ValueError):
                inline_media.write_file(output, invalid)
            self.assertEqual(output.getvalue(), b"")

    def test_file_writer_counts_bytes_and_validates_the_buffer_before_opening(self):
        data = array.array("H", [3, 5, 7, 9])
        expected = inline_media.packet(data.tobytes())
        self.assertEqual(inline_media.packet(data), expected)
        output = io.BytesIO()
        inline_media.write_file(output, data)
        self.assertEqual(output.getvalue(), expected + b"\r\n")
        output = io.BytesIO()
        with self.assertRaises(TypeError):
            inline_media.write_file(output, memoryview(b"abcdef")[::2])
        self.assertEqual(output.getvalue(), b"")

    def test_stalled_output_stops_and_reaps_a_blocked_encoder(self):
        for result in (0, None):
            with self.subTest(result=result), \
                    patch.object(stream_media, "probe", return_value=((320, 180), True)), \
                    patch.object(stream_media.subprocess, "Popen") as launch:
                proc = launch.return_value.__enter__.return_value
                proc.stdout.read1.return_value = b"first"
                proc.poll.return_value = None
                proc.wait.side_effect = [subprocess.TimeoutExpired("ffmpeg", 2), 0]
                sink = MagicMock()
                sink.write.return_value = result
                with self.assertRaisesRegex(OSError, "terminal write"):
                    stream_media.play(Path(__file__), sink)
                proc.terminate.assert_called_once_with()
                proc.kill.assert_called_once_with()
                self.assertEqual(proc.wait.call_args_list, [call(timeout=2), call()])
                self.assertEqual(sink.write.call_count, 1)

    def test_probe_ignores_cover_art_and_keeps_the_limiting_dimension(self):
        # 1077 * (640 / 1077) rounds below 640 in binary floating point.
        info = {"streams": [
            {"codec_type": "video", "width": 64, "height": 64,
             "disposition": {"attached_pic": 1}},
            {"codec_type": "audio"},
            {"codec_type": "video", "width": 1077, "height": 480},
        ]}
        with patch.object(stream_media.subprocess, "check_output", return_value=json.dumps(info)):
            self.assertEqual(stream_media.probe(Path("input"), 640, 360), ((640, 284), True))
        for invalid in ({}, {"streams": None}, {"streams": [None]},
                        {"streams": [{"codec_type": "video", "width": 22}]},
                        {"streams": [{"codec_type": "video", "width": "22", "height": 9}]}):
            with self.subTest(invalid=invalid), \
                    patch.object(stream_media.subprocess, "check_output", return_value=json.dumps(invalid)), \
                    self.assertRaises(ValueError):
                stream_media.probe(Path("input"), 640, 360)

    def test_invalid_sender_options_are_rejected_before_starting_a_codec(self):
        for options in ({"fps": 0}, {"fps": 61}, {"fps": 24.5}, {"fps": True},
                        {"cluster_ms": 50.5}, {"cluster_ms": 501}, {"av1_kbps": 2400},
                        {"max_width": 1}, {"max_height": None}):
            with self.subTest(options=options), \
                    patch.object(stream_media.subprocess, "check_output") as probe, \
                    patch.object(stream_media.subprocess, "Popen") as launch:
                with self.assertRaises(ValueError):
                    stream_media.play(Path(__file__), io.BytesIO(), **options)
                probe.assert_not_called()
                launch.assert_not_called()
        for size in ((1, 180), (321, 180), (1922, 20), (1280, 722)):
            with self.subTest(size=size), self.assertRaises(ValueError):
                stream_media.encoder(Path("input"), size, 24, False, False)
        for value in (0, 1.5, True, 65536):
            with self.subTest(value=value), self.assertRaises(ValueError):
                stream_media.packet(b"data", width=value)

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
