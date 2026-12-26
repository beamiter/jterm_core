#!/usr/bin/env python3
"""Check private Wayland keyboard delivery and raw PTY receipts without a display."""
import importlib.util
import io
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location("raw", Path(__file__).with_name("native-pty-burst-smoke.py"))
raw = importlib.util.module_from_spec(spec)
spec.loader.exec_module(raw)


class WaylandTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.path = Path(self.directory.name) / "rx.jsonl"
        self.node = dict(pid=7, id=50, shell="xdg_shell", focused=True)
        self.board = raw.WaylandKeys.__new__(raw.WaylandKeys)
        self.board.desktop = SimpleNamespace(window_node=lambda: self.node, window=50, app=SimpleNamespace(pid=7))

    def test_keymap_covers_every_burst_and_navigation_keeps_full_sequences(self):
        names = {key for _, keys in raw.cases() for key in keys}
        self.assertEqual(len({self.board.codes[k] for k in names}), len(names))
        cases = dict(raw.cases())
        self.assertEqual([len(cases[k]) for k in cases], [129, 112, 257, 514, 1])
        keyboard = self.board.device = SimpleNamespace(stdin=io.StringIO())
        keys = ["a", "1", "Left", "BackSpace", "Return"]
        expected = b"a1\x1b[D\x7f\r"
        self.path.write_text(json.dumps([0, "71"]) + "\n" + json.dumps([0, expected.hex()]) + "\n")
        with mock.patch.object(self.board, "ack") as ack:
            row, end = raw.trial(self.board, self.path, "navigation", keys, 1, 1, 1)
        self.assertTrue(row["ok"])
        self.assertEqual(end, 2)
        self.assertNotIn("x11_presses", row)
        self.assertEqual(row["wayland_acks"], len(keys))
        self.assertEqual(ack.call_count, 2 * len(keys))
        self.assertEqual(keyboard.stdin.getvalue(), "".join(
            f"{code} 1\n{code} 0\n" for code in [30, 2, 105, 14, 28]))

    def test_wrong_window_or_xwayland_never_receives_input(self):
        for mismatch in [dict(id=55), dict(shell="xwayland"), dict(focused=False), dict(pid=9)]:
            with mock.patch.dict(self.node, mismatch), mock.patch.object(self.board, "transition") as send:
                with self.assertRaises(RuntimeError):
                    self.board.inject(["q"], False)
                send.assert_not_called()

    def test_keyboard_must_acknowledge_each_transition(self):
        for response in ["", "error\n"]:
            self.board.device = SimpleNamespace(stdin=io.StringIO(), stdout=io.StringIO(response))
            with mock.patch.object(raw.select, "select", return_value=([self.board.device.stdout], [], [])):
                with self.assertRaisesRegex(RuntimeError, "keyboard missed"):
                    self.board.inject(["q"], False)

    def hold(self, before=b"hhh", tail=b"h", probe=b"z", quiet=True):
        self.path.write_text(json.dumps([0, "71"]) + "\n" + json.dumps([0, before.hex()]) + "\n")
        rows = [([(0, before), (0, tail)], before + tail, quiet), ([(0, probe)], probe, True)]
        with mock.patch.object(self.board, "transition") as send, mock.patch.object(raw.time, "sleep"), \
             mock.patch.object(raw, "read_until_quiet", side_effect=rows):
            row, end = raw.trial(self.board, self.path, "hold", ["h"], 1, 1, 1)
        self.assertEqual(send.call_args_list, [mock.call(35, True), mock.call(35, False),
                                               mock.call(44, True), mock.call(44, False)])
        self.assertEqual(end, 4)
        return row

    def test_hold_needs_real_pre_release_repeats_and_stops_before_next_key(self):
        row = self.hold()
        self.assertTrue(row["ok"])
        self.assertEqual(row["hold_repeats"], 3)
        self.assertTrue(row["hold_released"])
        self.assertNotIn("expected_bytes", row)
        for bad in [dict(before=b"h", tail=b"hh"), dict(tail=b"\r"), dict(quiet=False),
                    dict(probe=b"hz"), dict(probe=b"zh"), dict(probe=b"")]:
            self.assertFalse(self.hold(**bad)["ok"], bad)

    def test_quiet_before_keyup_cannot_count_as_post_release_quiet(self):
        held = [(0, b"hhh")]
        received = held + [(340_000_000, b"h")]
        with mock.patch.object(raw, "receive", side_effect=[held, received]), \
             mock.patch.object(raw, "clock", side_effect=[300_000_000, 310_000_000, 320_000_000, 525_000_000]), \
             mock.patch.object(raw.time, "sleep") as wait:
            chunks, got, quiet = raw.read_until_quiet(self.path, 0, 3, 1, since=300_000_000)
        self.assertTrue(quiet)
        self.assertEqual(chunks, received)
        self.assertEqual(got, b"hhhh")
        wait.assert_called_once()

    def test_leftover_input_fails_the_next_burst(self):
        self.path.write_text(json.dumps([0, "7a71"]) + "\n")
        with mock.patch.object(self.board, "transition"):
            row, _ = raw.trial(self.board, self.path, "type-128", ["q"], 1, 0, 1)
        self.assertFalse(row["ok"])

    def test_burst_waits_for_the_previous_group_without_discarding_its_bytes(self):
        # Two chunks of navigation sequences need three bytes per key.
        # A single substituted byte at a boundary must still fail the trial.
        expected = b"\x1b[D" * 48
        prior = [(0, b"q")]
        first = prior + [(0, expected[:-1] + b"A")]
        with mock.patch.object(self.board, "transition") as send, \
             mock.patch.object(raw, "receive", side_effect=[prior, first, first + [(0, b"x")]]), \
             mock.patch.object(raw.time, "sleep") as wait:
            row, end = raw.trial(self.board, self.path, "navigation", ["Left"] * 48 + ["x"], 1, 1, 1)
        wait.assert_called_once()
        self.assertEqual(send.call_count, 2 * 49)
        self.assertFalse(row["ok"])
        self.assertEqual(end, 3)
        self.assertEqual(row["expected_bytes"], row["received_bytes"])


if __name__ == "__main__":
    unittest.main()
