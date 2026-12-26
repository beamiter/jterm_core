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
        with mock.patch.object(quick.sidebar, "write_clipboard"), mock.patch.object(quick.time, "sleep"), \
                mock.patch.object(quick.sidebar, "read_clipboard", side_effect=[quick.SENTINEL, quick.SENTINEL, "./bad"]):
            with self.assertRaisesRegex(RuntimeError, "changed the clipboard"):
                quick.trial(desktop, "empty", "real", "Return", None)

    def test_bulk_copy_preserves_order_and_has_no_trailing_newline(self):
        desktop = mock.Mock(output=self.out, app=None)
        stale = quick.FIRST + "\n" + quick.SECOND + "\n"
        with mock.patch.object(quick.sidebar, "write_clipboard"), mock.patch.object(quick.time, "sleep"), \
                mock.patch.object(quick.sidebar, "read_clipboard", side_effect=[quick.SENTINEL, stale, stale]):
            with self.assertRaisesRegex(RuntimeError, "filtered expected"):
                quick.trial(desktop, *quick.CASES[0])

    def test_multiple_types_keep_first_occurrences_in_screen_order(self):
        case = next(case for case in quick.CASES if case[0] == "mixed")
        expected = "\n".join([quick.URL, quick.FIRST, quick.SECOND])
        self.assertEqual(case, ("mixed", "type:url,path src .rs", "ctrl+Return", expected))
        desktop = mock.Mock(output=self.out, app=None)
        for bad in (quick.URL, quick.FIRST + "\n" + quick.SECOND, expected + "\n" + quick.FIRST,
                    quick.FIRST + "\n" + quick.SECOND + "\n" + quick.URL):
            with mock.patch.object(quick.sidebar, "write_clipboard"), mock.patch.object(quick.time, "sleep"), \
                    mock.patch.object(quick.sidebar, "read_clipboard", side_effect=[quick.SENTINEL, bad, bad]):
                with self.assertRaisesRegex(RuntimeError, "mixed expected"):
                    quick.trial(desktop, *case)

    def test_wayland_selection_uses_private_clipboard_and_preserves_real_bytes(self):
        desktop = mock.Mock(spec=quick.sidebar.WaylandWindow, app=None, output=self.out, env={})
        expected = quick.CASES[0][-1].encode()
        results = [mock.Mock(returncode=0, stdout=data) for data in
                   (b"", quick.SENTINEL.encode(), expected, expected)]
        with mock.patch.object(quick.subprocess, "run", side_effect=results) as command, \
                mock.patch.object(quick.time, "sleep"):
            quick.trial(desktop, *quick.CASES[0])
        actions = [call.args[0][0] for call in command.call_args_list]
        self.assertEqual(actions, ["wl-copy", "wl-paste", "wl-paste", "wl-paste"])
        self.assertEqual(command.call_args_list[0].kwargs["input"], quick.SENTINEL.encode())
        self.assertEqual(desktop.key.call_args_list, [mock.call("ctrl+shift+space"), mock.call("ctrl+Return")])


if __name__ == "__main__":
    unittest.main()
