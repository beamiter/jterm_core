#!/usr/bin/env python3
"""Exercise the synchronized redraw probe on a private PTY without a GUI or Codex."""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock


script = Path(__file__).with_name("native-codex-burst-smoke.py")
spec = importlib.util.spec_from_file_location("burst", script)
burst = importlib.util.module_from_spec(spec)
spec.loader.exec_module(burst)


class OptionsTests(unittest.TestCase):
    def setUp(self):
        self.addCleanup(setattr, burst.sidebar, "check_collection", burst.sidebar.check_collection)

    def test_redraw_timings_require_sync_and_are_bounded(self):
        for args in (["--sync-clear-hold-ms", "45"],
                     ["--sync-clear-only", "--sync-clear-hold-ms", "0"],
                     ["--sync-clear-only", "--sync-clear-hold-ms", "501"],
                     ["--sync-clear-idle-ms", "0"],
                     ["--sync-clear-only", "--sync-clear-idle-ms", "-1"],
                     ["--sync-clear-only", "--sync-clear-idle-ms", "1001"]):
            argv = [str(script), "--output", "out", *args, "ember=/example"]
            with (
                self.subTest(args=args), mock.patch.object(sys, "argv", argv),
                mock.patch.object(burst.subprocess, "call"), mock.patch.object(burst.sidebar, "main"),
                contextlib.redirect_stderr(io.StringIO()) as stderr,
            ):
                with self.assertRaises(SystemExit) as error:
                    burst.main()
                self.assertEqual(error.exception.code, 2)
                self.assertIn(f"{args[-2]} requires", stderr.getvalue())

    def test_idle_precedes_the_pulse_and_only_hold_reaches_private_helper(self):
        for extra, hold, idle in (([], 45, 0), (["--sync-clear-idle-ms", "0"], 45, 0),
                                  (["--sync-clear-idle-ms", "1000"], 45, 1000),
                                  (["--sync-clear-hold-ms", "450", "--sync-clear-idle-ms", "650"], 450, 650)):
            argv = [str(script), "--output", "out", "--sync-clear-only", *extra, "ember=/example"]
            with (
                mock.patch.object(sys, "argv", argv), mock.patch.dict(os.environ, JTERM_PRIVATE_CLIPBOARD_TEST=""),
                mock.patch.object(burst.subprocess, "call") as xvfb,
                mock.patch.object(burst.sidebar, "main") as sidebar, mock.patch.object(burst, "exercise") as run,
            ):
                burst.main()
                self.assertEqual(xvfb.call_args.args[0][-len(argv):], argv)
                os.environ.update(xvfb.call_args.kwargs["env"])
                burst.main()
                burst.sidebar.check_collection()
                self.assertEqual(run.call_args.kwargs["hold_ms"], hold)
                self.assertEqual(run.call_args.kwargs["idle_ms"], idle)
                self.assertEqual(sidebar.call_args.kwargs["collection_helper"][-2:], ["--redraw-helper", str(hold)])


class RedrawTests(unittest.TestCase):
    def start_helper(self, hold_ms=45):
        self.root = Path(self.enter_tempdir())
        master, slave = os.openpty()
        self.addCleanup(os.close, master)
        self.master = master
        with contextlib.closing(os.fdopen(slave, "wb")) as output:
            self.helper = subprocess.Popen(
                [sys.executable, "-B", str(script), "--redraw-helper", str(hold_ms), str(self.root)],
                stdout=output, stdin=subprocess.DEVNULL)
        self.addCleanup(self.helper.wait, timeout=3)
        self.addCleanup(self.helper.terminate)
        # Keep cold Python imports out of the two-second PTY pulse deadline.
        burst.sidebar.wait_for((self.root / "pulse.ready").exists,
                               "redraw helper startup", self.helper, timeout=15)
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
        self.start_helper()
        for keys in ("zl", "zw"):
            row = {}
            stamps = burst.clear_during_redraw(self, self.root, self.helper, keys, row)
            self.read_exact(b"\x1b[?2026h\x1b[?2026l")
            self.assertNotIn("prior_idle_ns", row)
            proof = row["redraw"]
            times = [proof[name + "_ns"] for name in
                     ("start", "clear", "flushed", "end", "released", "export")]
            self.assertEqual(times, sorted(times))
            self.assertEqual(proof["hold_ms"], 45)
            self.assertGreaterEqual(times[3] - times[2], 45_000_000)
            self.assertEqual(stamps, [times[1], times[-1]])
        self.assertEqual("".join(self.keys), "zlzw")

    def test_slow_redraw_holds_until_release(self):
        self.start_helper(450)
        row = {}
        burst.clear_during_redraw(self, self.root, self.helper, "zw", row, hold_ms=450)
        self.read_exact(b"\x1b[?2026h\x1b[?2026l")
        proof = row["redraw"]
        self.assertEqual(proof["hold_ms"], 450)
        self.assertGreaterEqual(proof["end_ns"] - proof["flushed_ns"], 450_000_000)
        self.assertGreaterEqual(proof["export_ns"], proof["released_ns"])

    def test_delayed_clear_ages_the_excerpt_before_starting_the_watchdog(self):
        self.start_helper(450)
        row = {}
        before = burst.clock()
        burst.clear_during_redraw(self, self.root, self.helper, "zl", row, hold_ms=450, idle_ms=650)
        self.read_exact(b"\x1b[?2026h\x1b[?2026l")
        proof = row["redraw"]
        self.assertGreaterEqual(row["prior_idle_ns"], 650_000_000)
        self.assertGreaterEqual(proof["start_ns"] - before, row["prior_idle_ns"])
        self.assertGreaterEqual(proof["end_ns"] - proof["flushed_ns"], 450_000_000)
        self.assertEqual(self.keys, ["z", "l"])

    def test_premature_release_cannot_count_as_a_long_hold(self):
        self.start_helper()
        with self.assertRaisesRegex(RuntimeError, "requested hold"):
            burst.clear_during_redraw(self, self.root, self.helper, "zl", {}, hold_ms=450)
        self.assertEqual(self.keys, ["z"])

    def test_watchdog_ends_abandoned_pulse(self):
        for hold_ms, timeout_ms in ((45, 180), (450, 800)):
            self.start_helper(hold_ms)
            # Publish only the complete token, just like clear_during_redraw.
            request = self.root / "pulse.new"
            request.write_text("42")
            request.replace(self.root / "pulse.request")
            self.read_exact(b"\x1b[?2026h\x1b[?2026l")
            path = self.root / "42.done"
            burst.sidebar.wait_for(path.exists, "receipt", self.helper, timeout=1)
            start, end, released = json.loads(path.read_text())
            self.assertGreaterEqual(end - start, timeout_ms * 1_000_000)
            self.assertGreaterEqual(released, end)

    def test_late_clear_cannot_count_as_success(self):
        self.start_helper()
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
