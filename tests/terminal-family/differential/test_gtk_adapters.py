#!/usr/bin/env python3
"""Adapter checks; synthetic frames here are not frontend acceptance evidence."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import gtk_copy_adapter as adapter


def cells(text):
    return [{"text": character, "width": 1} for character in text]


class CopyProjection(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.context = adapter.build_adapter(adapter.ROOT, "HEAD")
        cls.binary, cls.receipt = cls.context.__enter__()

    @classmethod
    def tearDownClass(cls):
        cls.context.__exit__(None, None, None)

    def observe(self, rows, start, end, *, wrapped=None, suffix=None, margin=None):
        case = {"id": self.id(), "core_revision": self.receipt["core_revision"],
                "frame_scope": "synthetic adapter unit-test input",
                "frame": {"cols": len(rows[0]), "rows": rows,
                          "row_wrapped": wrapped or [False] * len(rows),
                          "wrap_copy_ends": suffix or [None] * len(rows),
                          "margin_gaps": margin or [None] * len(rows)},
                "selection": {"start": start, "end": end}}
        return adapter.run_case(self.binary, self.receipt, case)

    def copied(self, *args, **kwargs):
        result = self.observe(*args, **kwargs)
        self.assertEqual(result["status"], "observed", result)
        self.assertFalse(result["oracle_compared"])
        return result["text"]

    def test_soft_wrap_keeps_explicit_spaces(self):
        self.assertEqual(self.copied([cells("ab    "), cells("cd    ")],
                                    [0, 0], [1, 2], wrapped=[True, False]), "ab    cd")

    def test_hard_newline_is_preserved(self):
        self.assertEqual(self.copied([cells("ab    "), cells("cd    ")],
                                    [0, 0], [1, 2]), "ab    \ncd")

    def test_proven_suffix_uses_character_offsets_after_wide_cell(self):
        row = [{"text": "界", "width": 2}, {"text": "", "width": 0}] + cells("ab  ")
        self.assertEqual(self.copied([row, cells("xy    ")], [0, 0], [1, 2],
                                    wrapped=[True, False], suffix=[4, None]), "界abxy")

    def test_complete_combining_cluster_and_reversed_endpoints(self):
        row = [{"text": "A", "width": 1}, {"text": "e\u0301", "width": 1},
               {"text": "界", "width": 2}, {"text": "", "width": 0},
               {"text": "Z", "width": 1}, {"text": " ", "width": 1}]
        self.assertEqual(self.copied([row], [0, 1], [0, 5]), "e\u0301界Z")
        self.assertEqual(self.copied([row], [0, 5], [0, 1]), "e\u0301界Z")
        self.assertEqual(self.observe([row], [0, 1], [0, 3])["status"], "blocked")

    def test_combining_cluster_before_suffix(self):
        row = [{"text": "e\u0301", "width": 1}] + cells("ab   ")
        self.assertEqual(self.copied([row, cells("xy    ")], [0, 0], [1, 2],
                                    wrapped=[True, False], suffix=[3, None]), "e\u0301abxy")

    def test_line_separator_is_restored_before_suffix(self):
        self.assertEqual(self.copied([cells("x\u2028    "), cells("y     ")],
                                    [0, 0], [1, 1], wrapped=[True, False],
                                    suffix=[2, None]), "x\u2028y")

    def test_synthetic_margin_gap_is_removed(self):
        self.assertEqual(self.copied([cells("abc "), cells("xy  ")], [0, 0], [1, 2],
                                    wrapped=[True, False], margin=[3, None]), "abcxy")

    def test_end_of_frame_has_no_invented_newline(self):
        self.assertEqual(self.copied([cells("abcd")], [0, 0], [1, 0]), "abcd")
        self.assertEqual(self.copied([cells("abcd")], [0, 4], [1, 0]), "")

    def live_case(self, rows, start, end, *, suffix, colored, synthetic=None, wrapped=None, screen="primary"):
        case = {"id": self.id(), "core_revision": self.receipt["core_revision"],
                "frame_scope": "real Hosted engine; no native UI",
                "gtk_projection_source_sha256": self.receipt["gtk_projection_source_sha256"],
                "frame": {"cols": len(rows[0]), "rows": rows, "screen": screen,
                          "row_wrapped": wrapped or [False] * len(rows),
                          "wrap_copy_ends": synthetic or [None] * len(rows),
                          "margin_gaps": [None] * len(rows),
                          "gtk_copy_suffix_ends": suffix,
                          "gtk_linear_colored_erase_ends": colored},
                "selection": {"start": start, "end": end}}
        return case

    def test_live_hard_break_and_explicit_spaces(self):
        case = self.live_case([cells("ab    "), cells("cd    ")], [0, 0], [1, 2],
                              suffix=[4, 2], colored=[None, None])
        self.assertEqual(adapter.run_case(self.binary, self.receipt, case)["text"], "ab  \ncd")
        case["frame"]["gtk_copy_suffix_ends"][0] = None
        case["frame"]["gtk_linear_colored_erase_ends"][0] = 2
        self.assertEqual(adapter.run_case(self.binary, self.receipt, case)["text"], "ab\ncd")
        case["selection"]["start"] = [0, 2]
        self.assertEqual(adapter.run_case(self.binary, self.receipt, case)["text"], "    \ncd")

    def test_live_alternate_boundary_and_reverse(self):
        case = self.live_case([cells("AB  "), cells("X   ")], [0, 2], [1, 1],
                              suffix=[2, 1], colored=[None, None],
                              synthetic=[2, None], wrapped=[True, False], screen="alternate")
        self.assertEqual(adapter.run_case(self.binary, self.receipt, case)["text"], " X")
        case["selection"] = {"start": [1, 1], "end": [0, 2]}
        self.assertEqual(adapter.run_case(self.binary, self.receipt, case)["text"], " X")
        case["selection"]["end"] = [0, 3]
        self.assertEqual(adapter.run_case(self.binary, self.receipt, case)["text"], "X")

    def test_live_wide_and_combining_projection_offsets(self):
        first = [{"text": "界", "width": 2}, {"text": "", "width": 0},
                 {"text": "e\u0301", "width": 1}] + cells("   ")
        case = self.live_case([first, cells("X     ")], [0, 0], [1, 1],
                              suffix=[4, 1], colored=[None, None])
        self.assertEqual(adapter.run_case(self.binary, self.receipt, case)["text"], "界e\u0301 \nX")
        # A same-row selection never uses the crossing-only erase cutoff.
        case["frame"]["gtk_copy_suffix_ends"][0] = None
        case["frame"]["gtk_linear_colored_erase_ends"][0] = 3
        case["selection"] = {"start": [0, 0], "end": [0, 6]}
        self.assertEqual(adapter.run_case(self.binary, self.receipt, case)["text"], "界e\u0301   ")

    def test_reviewed_selection_formatting_preserves_projection_and_exact_receipt(self):
        source = adapter.git(adapter.ROOT, "show", "HEAD:" + adapter.SOURCE_PATH)
        item = adapter.braced_item(source, "\nfn selected_text(")
        before = ".and_then(|(frame, gaps)| RowSource::Live(frame, index, *gaps).linear_colored_erase_end())"
        after = (".and_then(|(frame, gaps)| {\n"
                 "                RowSource::Live(frame, index, *gaps).linear_colored_erase_end()\n"
                 "            })")
        if before in item:
            old_item, new_item = item, item.replace(before, after)
        else:
            self.assertIn(after, item)
            old_item, new_item = item.replace(after, before), item
        self.assertEqual({adapter.digest(old_item), adapter.digest(new_item)},
                         adapter.REVIEWED_LIVE_SELECTION_SHA256)
        self.assertEqual(adapter.row_projection_source(source.replace(item, old_item)),
                         adapter.row_projection_source(source.replace(item, new_item)))
        self.assertEqual(self.receipt["live_selection_sha256"], adapter.digest(item))

    def test_unreviewed_selection_shape_blocks_projection(self):
        source = adapter.git(adapter.ROOT, "show", "HEAD:" + adapter.SOURCE_PATH)
        self.assertIsNotNone(adapter.row_projection_source(source))
        modified = source.replace("copied.insert(0, ' ');", "copied.insert(0, 'x');", 1)
        self.assertNotEqual(source, modified)
        with self.assertRaises(adapter.Blocked):
            adapter.row_projection_source(modified)

    def test_live_projection_missing_or_mismatched_is_blocked(self):
        case = self.live_case([cells("ab  ")], [0, 0], [0, 4],
                              suffix=[2], colored=[None])
        case["gtk_projection_source_sha256"] = "0" * 64
        self.assertEqual(adapter.run_case(self.binary, self.receipt, case)["status"], "blocked")
        case["gtk_projection_source_sha256"] = self.receipt["gtk_projection_source_sha256"]
        case["frame"]["gtk_copy_suffix_ends"] = [5]
        self.assertEqual(adapter.run_case(self.binary, self.receipt, case)["status"], "blocked")
        del case["frame"]["gtk_copy_suffix_ends"]
        self.assertEqual(adapter.run_case(self.binary, self.receipt, case)["status"], "blocked")

    def test_mixed_revision_is_blocked(self):
        result = adapter.run_case(self.binary, self.receipt,
                                  {"id": "mixed", "core_revision": "0" * 40})
        self.assertEqual(result["status"], "blocked")
        self.assertFalse(result["executed"])

    def test_old_production_source_does_not_gain_new_suffix_policy(self):
        revision = "cf56839b3b53c3ab507df7f7c59304076694e7d7"
        try:
            source, receipt = adapter.production_source(adapter.ROOT, revision)
        except adapter.Blocked as error:
            self.skipTest("historical source is unavailable in this checkout: " + str(error))
        self.assertFalse(receipt["supports_synthetic_suffix"])
        with adapter.build_adapter(adapter.ROOT, revision) as (binary, receipt):
            result = adapter.run_case(binary, receipt, {
                "id": "old-source", "core_revision": revision,
                "frame_scope": "synthetic adapter unit-test input",
                "frame": {"cols": 4, "rows": [cells("ab  "), cells("cd  ")],
                          "row_wrapped": [True, False], "wrap_copy_ends": [2, None],
                          "margin_gaps": [None, None]},
                "selection": {"start": [0, 0], "end": [1, 2]},
            })
            self.assertEqual(result["status"], "observed", result)
            self.assertEqual(result["text"], "ab  cd")


class NativeWrapper(unittest.TestCase):
    def test_missing_binary_and_corpus_are_reported_without_false_pass(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            corpus = root / "cases.json"
            corpus.write_text(json.dumps({"cases": [{"id": "erase", "categories": ["erase"]}]}))
            output = root / "native.json"
            result = subprocess.run([
                sys.executable, str(Path(__file__).with_name("gtk_frontend.py")),
                "--frontend", "anvil", "--binary", str(root / "missing-anvil"),
                "--suite", "selection", "--corpus", str(corpus), "--output", str(output),
            ], text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30)
            self.assertEqual(result.returncode, 2, result.stderr)
            report = json.loads(output.read_text())
            self.assertEqual(report["status"], "blocked")
            self.assertFalse(report["corpus_replayed"])
            self.assertFalse(report["cases"][0]["executed"])
            self.assertEqual(report["regressions"], [])


if __name__ == "__main__":
    unittest.main()
