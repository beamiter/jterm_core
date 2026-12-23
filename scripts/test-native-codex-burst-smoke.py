#!/usr/bin/env python3
"""Exercise the synchronized redraw probe on a private PTY without a GUI or Codex."""
import contextlib
import importlib.util
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time
import unittest


script = Path(__file__).with_name("native-codex-burst-smoke.py")
spec = importlib.util.spec_from_file_location("burst", script)
burst = importlib.util.module_from_spec(spec)
spec.loader.exec_module(burst)


class RedrawTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enter_tempdir())
        master, slave = os.openpty()
        self.addCleanup(os.close, master)
        self.master = master
        with contextlib.closing(os.fdopen(slave, "wb")) as output:
            self.helper = subprocess.Popen(
                [sys.executable, "-B", str(script), "--redraw-helper", str(self.root)],
                stdout=output, stdin=subprocess.DEVNULL)
        self.addCleanup(self.helper.wait, timeout=3)
        self.addCleanup(self.helper.terminate)
        self.keys = []

    def enter_tempdir(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        return directory.name

    def read_exact(self, expected):
        actual = b""
        while len(actual) < len(expected):
            self.assertTrue(select.select([self.master], [], [], 3)[0])
            chunk = os.read(self.master, 1024)
            self.assertTrue(chunk)
            actual += chunk
        self.assertEqual(actual, expected)

    def send(self, key, gap):
        self.keys.append(key)
        return [burst.clock()]

    def test_export_follows_each_release(self):
        for keys in ("zl", "zw"):
            row = {}
            stamps = burst.clear_during_redraw(self, self.root, self.helper, keys, row)
            self.read_exact(b"\x1b[?2026h\x1b[?2026l")
            proof = row["redraw"]
            times = [proof[name + "_ns"] for name in
                     ("start", "clear", "flushed", "end", "released", "export")]
            self.assertEqual(times, sorted(times))
            self.assertLess(times[2], times[3])
            self.assertEqual(stamps, [times[1], times[-1]])
        self.assertEqual("".join(self.keys), "zlzw")

    def test_watchdog_ends_abandoned_pulse(self):
        (self.root / "pulse.request").write_text("42")
        self.read_exact(b"\x1b[?2026h\x1b[?2026l")
        path = self.root / "42.done"
        burst.sidebar.wait_for(path.exists, "receipt", self.helper, timeout=1)
        start, end, released = json.loads(path.read_text())
        self.assertGreaterEqual(end - start, 180_000_000)
        self.assertGreaterEqual(released, end)

    def test_late_clear_cannot_count_as_success(self):
        def late_send(key, gap):
            self.keys.append(key)
            time.sleep(.3)
            return [burst.clock()]
        self.send = late_send
        with self.assertRaisesRegex(RuntimeError, "not dispatched within"):
            burst.clear_during_redraw(self, self.root, self.helper, "zl", {})
        self.assertEqual(self.keys, ["z"])


if __name__ == "__main__":
    unittest.main()
