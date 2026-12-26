#!/usr/bin/env python3
"""Test the Quick Select PTY fixture and evidence checks without a display."""
import importlib.util
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

script = Path(__file__).with_name("native-quick-select-smoke.py")
spec = importlib.util.spec_from_file_location("quick", script)
quick = importlib.util.module_from_spec(spec)
spec.loader.exec_module(quick)


class QuickSelectTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.out = Path(directory.name) / "run with spaces"
        self.env, self.work = quick.prepare(self.out)

    def test_shell_paints_after_resize_then_updates_and_records_raw_input(self):
        master, slave = os.openpty()
        self.addCleanup(os.close, master)
        with os.fdopen(slave, "r+b", buffering=0) as tty:
            app = subprocess.Popen([self.env["SHELL"]], env=self.env, cwd=self.work,
                                   stdin=tty, stdout=tty)
        self.addCleanup(app.wait, 3)
        self.addCleanup(app.terminate)

        def read_until(target):
            deadline = time.monotonic() + 5
            data = bytearray()
            while target not in data and time.monotonic() < deadline:
                if select.select([master], [], [], .1)[0]:
                    data.extend(os.read(master, 4096))
            self.assertIn(target, data)
            return bytes(data)

        (self.out / "go").touch()
        start = read_until(b"48;2;67;233;143m")
        for value in (quick.SECOND, quick.ARTIFACT, quick.OLD):
            self.assertIn(value.encode(), start)
        self.assertNotIn(quick.NEW.encode(), start)
        os.write(master, b"a\r\x1b")
        (self.out / "refresh").touch()
        update = read_until(b"48;2;232;113;28m")
        self.assertIn(quick.NEW.encode(), update)
        self.assertNotIn(b"a\r", update)
        path = self.out / "received"
        quick.sidebar.wait_for(lambda: path.stat().st_size >= 3, "raw input", app, timeout=4)
        self.assertEqual(path.read_bytes(), b"a\r\x1b")

    def test_probe_rejects_a_key_that_leaked_into_the_terminal(self):
        received = self.out / "received"
        received.write_bytes(b"q\ra")
        desktop = mock.Mock(output=self.out, app=None)
        with self.assertRaisesRegex(RuntimeError, "Unexpected PTY input"):
            quick.probe(desktop, b"q", "a")

    def test_empty_filter_rejects_a_stale_bulk_copy(self):
        desktop = mock.Mock(output=self.out, app=None)
        with mock.patch.object(quick.subprocess, "run"), mock.patch.object(quick.time, "sleep"), \
                mock.patch.object(quick, "clipboard", side_effect=[quick.SENTINEL, quick.SENTINEL, "./bad"]):
            with self.assertRaisesRegex(RuntimeError, "changed the clipboard"):
                quick.trial(desktop, "empty", "real", "Return", None)

    def test_bulk_copy_preserves_order_and_has_no_trailing_newline(self):
        desktop = mock.Mock(output=self.out, app=None)
        stale = quick.FIRST + "\n" + quick.SECOND + "\n"
        with mock.patch.object(quick.subprocess, "run"), mock.patch.object(quick.time, "sleep"), \
                mock.patch.object(quick, "clipboard", side_effect=[quick.SENTINEL, stale, stale]):
            with self.assertRaisesRegex(RuntimeError, "filtered expected"):
                quick.trial(desktop, *quick.CASES[0])


if __name__ == "__main__":
    unittest.main()
