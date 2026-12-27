"""Checks for the visible video and SDL continuity probes."""
import json
from pathlib import Path
import runpy
import shlex
import tempfile
import unittest
from unittest.mock import Mock, patch

import numpy as np
from PIL import Image

from stream_probe import frame_number, media_rectangle
from stream_pcm import pcm_activity


def scanline(n):
    rgb = 0xFA0000 if n // 24 % 2 == 0 else 0x0000FA
    return [rgb | (0x002800 if n & (1 << i) else 0) for i in range(12)]


class ProbeTest(unittest.TestCase):
    def test_wayland_probe_requires_a_visible_native_surface_for_the_launched_pid(self):
        native = runpy.run_path(str(Path(__file__).with_name("native-media-smoke.py")))
        node = dict(id=19, pid=113, shell="xdg_shell", window=None, visible=True)
        for override in (dict(pid=114), dict(visible=False), dict(window=9), dict(shell="xwayland")):
            tree = {"nodes": [dict(node, **override)]}
            with patch("subprocess.check_output", return_value=json.dumps(tree)):
                self.assertIsNone(native["wayland_window"](113))
        tree = {"floating_nodes": [{"nodes": [node]}]}
        with patch("subprocess.check_output", return_value=json.dumps(tree)):
            self.assertEqual(native["wayland_window"](113)["id"], 19)

    def test_wayland_scanline_keeps_all_twelve_bits_and_rejects_bad_geometry(self):
        native = runpy.run_path(str(Path(__file__).with_name("native-media-smoke.py")))
        counter = native["wayland_counter"]
        for n in (0, 23, 24, 127, 4095):
            row = bytearray(320 * 3)
            for x, rgb in zip(range(50, 280, 20), scanline(n)):
                row[3*x:3*x+3] = rgb.to_bytes(3, "big")
            with patch("subprocess.check_output", return_value=b"P6\n320 1\n255\n" + row) as run:
                self.assertEqual(counter((10, 70, 329, 249)), n)
                self.assertIn("10,159 320x1", run.call_args.args[0])
        with patch("subprocess.check_output", return_value=b"P6\n1 1\n255\nabc"):
            with self.assertRaisesRegex(RuntimeError, "geometry"):
                counter((10, 70, 329, 249))

    def test_default_stream_uses_only_the_input_path_and_optional_codec(self):
        native = runpy.run_path(str(Path(__file__).with_name("native-media-smoke.py")))
        fixture = native["stream_fixture"]
        path = Path("/tmp/stream with spaces.mp4")
        with patch.dict(fixture.__globals__, {"make_fixture": Mock(return_value=path)}):
            for av1 in (False, True):
                script = fixture(path.parent, 5, av1, False, 320, 24, 100, False, defaults=True)
                line = next(line for line in script.splitlines() if "stream_media.py" in line)
                args = shlex.split(line.split(" && touch")[0])
                self.assertEqual(args[3:], [str(path)] + (["--av1"] if av1 else []))
            fixed = fixture(path.parent, 5, False, True, 320, 24, 100, False)
            self.assertIn("--width 16 --height 6 --stretch --mute", fixed)

    def test_all_identifiers(self):
        for n in range(4096):
            self.assertEqual(frame_number(scanline(n)), n)

    def test_mixed_or_obscured_picture(self):
        self.assertIsNone(frame_number(scanline(0)[:-1]))
        self.assertIsNone(frame_number([0xFFFFFF] * 12))
        self.assertIsNone(frame_number(scanline(7)[:6] + scanline(24)[6:]))
        self.assertIsNone(frame_number([0xFA0000 | (rgb & 0xFF00) for rgb in scanline(24)]))

    def test_compressed_reference_detects_repeated_counter(self):
        audit = runpy.run_path(str(Path(__file__).with_name("stream-counter-audit.py")))
        stripe = bytearray(320 * 2 * 3)
        rows = bytearray()
        for n in (0, 1, 1):
            for x, rgb in zip(range(50, 280, 20), scanline(n)):
                stripe[x * 3:x * 3 + 3] = rgb.to_bytes(3, "big")
            rows.extend(stripe)
        with patch("subprocess.check_output", return_value=bytes(rows)):
            result = audit["counters"](Path("sample.mkv"), 3)
            self.assertEqual(result["errors"], [[2, 1]])
            self.assertEqual(result["absent"], [2])
            with self.assertRaises(RuntimeError):
                audit["counters"](Path("sample.mkv"), 4)

    def test_codec_overlap_never_credits_missed_pictures(self):
        audit = runpy.run_path(str(Path(__file__).with_name("stream-counter-audit.py")))
        report = dict(codec="av1", seconds=1, fps=24, cluster_ms=100, video_width=320, video_height=180)
        samples = [(n, n / 24) for n in range(24) if n not in (3, 5)]
        reference = dict(absent=[2, 3])
        result = audit["compare"](report, samples, reference, "av1", 1)
        self.assertEqual(result["observed"], 22)
        self.assertEqual(result["missing"], [3, 5])
        self.assertEqual(result["also_absent_in_reference"], [3])
        self.assertEqual(result["absent_only_in_window"], [5])
        with self.assertRaises(ValueError):
            audit["compare"](report, samples, reference, "h264", 1)
        with self.assertRaises(ValueError):
            audit["compare"](report, samples + [(23, 1)], reference, "av1", 1)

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

    def test_first_pcm_position_precedes_full_screen_scan(self):
        module = runpy.run_path(str(Path(__file__).with_name("native-media-smoke.py")))
        capture = module["capture_numbered"]
        with tempfile.TemporaryDirectory() as folder:
            home = Path(folder)
            audio = home / "output.pcm"

            def detect(*args):
                # The sink advances between screenshot and frame identification.
                audio.write_bytes(bytes(192000))
                return (0, 0, 79, 49)

            with patch.dict(capture.__globals__, grab=lambda: Image.new("RGB", (80, 50), "red"),
                            media_rectangle=detect):
                for expected in (None, 0.25):
                    if expected is not None:
                        audio.write_bytes(bytes(48000))
                    process = Mock()
                    process.poll.side_effect = [None, 0]
                    meter = module["FrameMeter"](1)
                    meter.start = Mock()
                    capture(process, home, home, 0, meter, 24)
                    self.assertEqual(meter.markers[0][1], expected)

    def test_desktop_rejects_unrelated_red_and_reacquires_after_move(self):
        sample = runpy.run_path(str(Path(__file__).with_name("stream-desktop.py")))["sample"]

        class Display:
            primary_monitor = dict(top=0, left=-160, width=160, height=120)

            def __init__(self):
                # A double-density display with a large unrelated red panel.
                self.bgra = np.zeros((240, 320, 4), dtype=np.uint8)
                self.bgra[:120, :, 2] = 250

            def grab(self, area):
                if area is self.primary_monitor:
                    return self.bgra
                return self.bgra[150:230, 0:160]

        screen = Display()
        self.assertEqual(sample(screen, None, 96), (None, None))
        screen.bgra[150:230, :160, 2] = 250
        screen.bgra[150:170, :40, 1] = 40
        screen.bgra[150:170, 80:120, 1] = 40
        box, n = sample(screen, None, 96)
        self.assertEqual(box, dict(top=75, left=-160, width=80, height=40))
        self.assertEqual(n, 0)
        self.assertEqual(sample(screen, box, 96), (box, 0))
        screen.bgra[150:, :, :] = 0
        self.assertEqual(sample(screen, box, 96), (None, None))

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
