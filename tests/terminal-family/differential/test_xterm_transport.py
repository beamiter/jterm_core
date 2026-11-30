#!/usr/bin/env python3
"""Protocol integrity tests with synthetic X11 replies; no native pass receipts."""
from pathlib import Path
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import xterm_oracle as oracle


class PrimaryProperty(unittest.TestCase):
    def test_complete_utf8_preserves_spaces_newline_and_uncomposed_marks(self):
        raw = " q\u0301\u0308  \n".encode()
        self.assertEqual(oracle._selection_bytes(0, 100, 100, 8, 0, raw), raw)

    def test_empty_valid_property_is_not_confused_with_protocol_failure(self):
        self.assertEqual(oracle._selection_bytes(0, 100, 100, 8, 0, b""), b"")

    def test_incr_or_other_target_is_rejected_without_fallback(self):
        with self.assertRaisesRegex(RuntimeError, "invalid selection property"):
            oracle._selection_bytes(0, 101, 100, 8, 0, b"abcd")

    def test_non_byte_property_is_rejected(self):
        for size in (16, 32):
            with self.subTest(size=size), self.assertRaises(RuntimeError):
                oracle._selection_bytes(0, 100, 100, size, 0, b"abcd")

    def test_partial_property_is_rejected(self):
        with self.assertRaises(RuntimeError):
            oracle._selection_bytes(0, 100, 100, 8, 1, b"abc")

    def test_xlib_error_cannot_pass_even_with_plausible_bytes(self):
        with self.assertRaises(RuntimeError):
            oracle._selection_bytes(1, 100, 100, 8, 0, b"abc")

    def test_invalid_utf8_is_not_replaced_or_dropped(self):
        with self.assertRaises(UnicodeDecodeError):
            oracle._selection_bytes(0, 100, 100, 8, 0, b"A\x95B")

    def test_capture_limit_is_enforced(self):
        with self.assertRaisesRegex(RuntimeError, "capture limit"):
            oracle._selection_bytes(0, 100, 100, 8, 0, b"a" * 1048577)


class CurrentOwnerFence(unittest.TestCase):
    def mouse(self, owners):
        mouse = oracle.MouseSelection.__new__(oracle.MouseSelection)
        iterator = iter(owners)
        mouse.x = SimpleNamespace(XGetSelectionOwner=lambda *_: next(iterator))
        mouse.display, mouse.primary = 1, 1
        mouse.windows = {100, 200}
        mouse.trace = {}
        return mouse

    def test_nonzero_foreign_owner_cannot_satisfy_fence(self):
        mouse = self.mouse([999])
        with patch.object(oracle.time, "monotonic", side_effect=[0, 5]):
            with self.assertRaisesRegex(RuntimeError, "current xterm"):
                mouse._wait_owner()
        self.assertEqual(mouse.trace["owner_transitions"], [999])

    def test_waits_for_current_descendant_after_foreign_owner_and_none(self):
        mouse = self.mouse([999, 0, 200])
        with patch.object(oracle.time, "sleep"), patch.object(oracle.time, "monotonic", return_value=0):
            self.assertEqual(mouse._wait_owner(), 200)
        self.assertEqual(mouse.trace["owner_transitions"], [999, 0, 200])

    def test_diagnostic_keeps_no_owner_failure(self):
        mouse = self.mouse([0])
        with patch.object(oracle.time, "monotonic", side_effect=[0, 5]):
            with self.assertRaises(RuntimeError):
                mouse._wait_owner()
        self.assertEqual(mouse.trace["owner_transitions"], [0])


class WindowGeometryFence(unittest.TestCase):
    def test_waits_for_viewable_window_at_final_pixel_geometry(self):
        mouse = oracle.MouseSelection.__new__(oracle.MouseSelection)
        mouse.display, mouse.window, mouse.trace = 1, 100, {}
        observed = iter([(84, 84, 0), (84, 84, 2), (104, 84, 2)])
        def attributes(_display, _window, output):
            output._obj.width, output._obj.height, output._obj.map_state = next(observed)
            return 1
        mouse.x = SimpleNamespace(XGetWindowAttributes=attributes, XQueryTree=lambda *_: 1)
        with patch.object(oracle.time, "sleep") as sleep, patch.object(oracle.time, "monotonic", return_value=0):
            mouse.prepare(4, 10, [20, 10])
        self.assertEqual(sleep.call_count, 2)
        self.assertEqual(mouse.trace["window_geometry"], {"width": 104, "height": 84, "map_state": 2})
        self.assertEqual(mouse.windows, {100})


if __name__ == "__main__":
    unittest.main()
