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
