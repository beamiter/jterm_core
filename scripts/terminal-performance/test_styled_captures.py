"""Acceptance and negative controls for the real PTY comparison."""
from pathlib import Path
import runpy
import unittest


MODULE = runpy.run_path(str(Path(__file__).with_name("styled-captures.py")))


def fixture():
    states, extra = {}, {}
    for key in ("baseline", "jterm", "baseline-tracked", "jterm-tracked", "ghostty", "libvte"):
        offset = 1 if key == "ghostty" else 0
        rows = ["older"] * offset + ["a"] * 42
        heads = [[i, 0, text[0]] for i, text in enumerate(rows)]
        states[key] = dict(cursor=[39, 0], history_rows=2 + offset,
                           columns=120, rows=40, row_text=rows, nonblank_column_heads=heads)
        extra[key] = {} if key == "libvte" else {
            "nonblank_styles": [[i, 0, 1, 2, 0] for i in range(len(rows))],
            "background_columns": [[r, c, 0] for r in range(len(rows)) for c in range(120)],
        }
    return states, extra


class CaptureTests(unittest.TestCase):
    def test_all_sources_are_complete_captures(self):
        for name in MODULE["CAPTURES"]:
            data, repeats = MODULE["payload"](name)
            self.assertGreaterEqual(len(data) * repeats, 8 * 1024**2, name)
            self.assertIn(b"\r\n", data, name)
        raw, count = MODULE["payload"]("grep")
        reduced, reduced_count = MODULE["payload"]("grep-ne")
        self.assertEqual(count, reduced_count)
        self.assertEqual(raw.replace(b"\x1b[K", b""), reduced)

    def test_only_older_peer_rows_may_differ(self):
        states, extra = fixture()
        check = MODULE["check_projection"]
        self.assertEqual(check(states, extra, 2)["ghostty"], 3)
        states["ghostty"]["history_rows"] = 1
        with self.assertRaisesRegex(ValueError, "saved rows"):
            check(states, extra, 2)

    def test_every_peer_and_the_tracked_profile_are_checked(self):
        for name, field in (("ghostty", "nonblank_styles"), ("baseline", "background_columns"),
                            ("jterm-tracked", "nonblank_styles")):
            states, extra = fixture()
            extra[name][field][-1][-1] += 1
            with self.assertRaisesRegex(ValueError, "projection differs"):
                MODULE["check_projection"](states, extra, 2)
        states, extra = fixture()
        states["libvte"]["cursor"][0] -= 1
        with self.assertRaisesRegex(ValueError, "projection differs"):
            MODULE["check_projection"](states, extra, 2)

    def test_missing_style_records_fail_even_if_both_engines_omit_them(self):
        for field in ("nonblank_styles", "background_columns"):
            states, extra = fixture()
            for value in extra.values():
                value.pop(field, None)
            with self.assertRaisesRegex(ValueError, "incomplete"):
                MODULE["check_projection"](states, extra, 2)


if __name__ == "__main__":
    unittest.main()
