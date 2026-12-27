#!/usr/bin/env python3
"""Exercise the held-key test driver without a display or an external clipboard."""
import importlib.util
import runpy
from pathlib import Path
import tempfile
import unittest
from unittest import mock

path = Path(__file__).with_name("native-quick-select-hold-smoke.py")
spec = importlib.util.spec_from_file_location("hold", path)
hold = importlib.util.module_from_spec(spec)
spec.loader.exec_module(hold)


class HoldTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.received = Path(directory.name) / "received"
        self.received.write_bytes(b"q")
        self.desktop = mock.Mock(app=None)
        self.keyboard = hold.Keyboard(self.desktop, mock.Mock(backend="x11"))
        sleep = mock.patch.object(hold.time, "sleep")
        sleep.start()
        self.addCleanup(sleep.stop)

    def test_desktop_contract_covers_every_dispatched_case(self):
        desktop = runpy.run_path(str(Path(__file__).with_name("native-desktop-smoke.py")))
        self.assertEqual(list(hold.CASES), desktop["HOLD_CASES"])

    def test_ctrl_and_shift_are_up_while_return_remains_down_even_on_failure(self):
        events = []
        self.keyboard.change = lambda key, down: events.append((key, down))

        def fail():
            events.append("copy")
            raise TimeoutError()

        with self.assertRaises(TimeoutError):
            self.keyboard.send("Return", ("Control_L", "Shift_L"), hold=True, wait_for_copy=fail)
        self.assertEqual(events, [
            ("Control_L", True), ("Shift_L", True), ("Return", True),
            ("Shift_L", False), ("Control_L", False), "copy", ("Return", False),
        ])

    def test_disabled_or_corrupt_repeat_cannot_pass_calibration(self):
        for data in (b"q", b"q1", b"q11", b"q111n", b"n111"):
            self.received.write_bytes(data)
            with self.assertRaisesRegex(RuntimeError, "did not repeat"):
                hold.calibrate(self.keyboard, "1", self.received, b"q")
        self.received.write_bytes(b"q111")
        self.assertEqual(hold.calibrate(self.keyboard, "1", self.received, b"q"), (b"q111", 2))

    def run_names(self, during=b"", fresh=b"nz", copied="code.py"):
        def send(key, modifiers=(), *, hold=False, wait_for_copy=None):
            if hold:
                self.received.write_bytes(b"q" + during)
                wait_for_copy()
            elif key == "z":
                self.received.write_bytes(b"q" + fresh)

        self.keyboard.send = send
        reads = [hold.quick.SENTINEL, copied, copied, copied]
        with mock.patch.object(hold.sidebar, "write_clipboard"), \
                mock.patch.object(hold.sidebar, "read_clipboard", side_effect=reads):
            return hold.trial(self.desktop, self.keyboard, "names", self.received, b"q")

    def test_both_early_and_late_repeats_are_reported(self):
        with self.assertRaisesRegex(RuntimeError, "leaked PTY"):
            self.run_names(during=b"n")
        with self.assertRaisesRegex(RuntimeError, "expected fresh"):
            self.run_names(fresh=b"nnz")
        with self.assertRaisesRegex(RuntimeError, "names expected"):
            self.run_names(copied="code.py\n")
        self.assertEqual(self.run_names(), b"qnz")


if __name__ == "__main__":
    unittest.main()
