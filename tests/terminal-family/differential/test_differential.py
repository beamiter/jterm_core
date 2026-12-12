#!/usr/bin/env python3
"""Fail-closed harness tests, not terminal or frontend acceptance evidence.

These exercise evidence integrity and comparison rules with explicit synthetic
receipts. No test emits a native observation or manufactures an oracle fixture.
"""
from __future__ import annotations

import copy
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location("copy_differential_runner", HERE / "run.py")
runner = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(runner)


def corpus():
    return {
        "schema_version": 1,
        "required_categories": ["selection"],
        "cases": [{"id": "literal-control", "rows": 4, "cols": 8,
                   "operations": [{"write": "abc"}],
                   "selection": {"start": [0, 0], "end": [0, 3]},
                   "categories": ["selection"], "comparison": "xterm398"}],
    }


def receipt(text="abc", *, identity="literal-control"):
    return {
        "id": identity, "status": "observed", "copy_hex": text.encode("utf-8").hex(),
        "cpr": [1, 4], "geometry": {"rows": 4, "cols": 8},
        "selection": {"start": [0, 0], "end": [0, 3]},
        "fragmentation": "whole", "process_exit": 0,
    }


def oracle_report(data):
    return {
        "schema_version": 1, "corpus_sha256": runner.digest(runner.canonical(data)),
        "oracle": {"version": "XTerm(398)", "binary_sha256": "a" * 64,
                   "resize_policy": "physical"},
        "fragmentation": "whole", "records": [receipt()],
    }


class ExactBytes(unittest.TestCase):
    def setUp(self):
        self.case = corpus()["cases"][0]

    def compare(self, want, got, **options):
        return runner.compare(self.case, receipt(want), receipt(got), **options)

    def test_identical_receipts_pass(self):
        self.assertEqual(self.compare("abc", "abc")["status"], "pass")

    def test_trailing_spaces_are_not_trimmed(self):
        result = self.compare("abc \n", "abc\n")
        self.assertEqual(result["status"], "mismatch")
        self.assertEqual(result["oracle_copy_hex"], b"abc \n".hex())
        self.assertFalse(result["raw_equal"])

    def test_combining_sequences_are_not_nfc_normalized(self):
        result = self.compare("e\u0301", "\u00e9")
        self.assertEqual(result["status"], "mismatch")
        self.assertEqual(result["oracle_copy_hex"], "65cc81")
        self.assertEqual(result["actual_copy_hex"], "c3a9")
        self.assertEqual(result["byte_difference_kind"], "canonical_unicode")
        self.assertFalse(result["raw_equal"])

    def test_canonical_annotation_requires_matching_geometry_and_cursor(self):
        expected = receipt("e\u0301")
        actual = receipt("\u00e9")
        actual["cpr"] = [4, 4]
        result = runner.compare(self.case, expected, actual)
        self.assertEqual(result["status"], "mismatch")
        self.assertNotIn("byte_difference_kind", result)
        actual = receipt("\u00e9")
        del actual["geometry"]
        result = runner.compare(self.case, expected, actual)
        self.assertNotIn("byte_difference_kind", result)

    def test_canonical_annotation_does_not_cover_space_loss_or_compatibility_folds(self):
        for expected, actual in (("e\u0301 ", "\u00e9"), ("①", "1"), ("a\nb", "ab")):
            with self.subTest(expected=expected, actual=actual):
                result = self.compare(expected, actual)
                self.assertEqual(result["status"], "mismatch")
                self.assertNotIn("byte_difference_kind", result)

    def test_hard_newlines_are_not_joined(self):
        self.assertEqual(self.compare("ab\ncd", "abcd")["status"], "mismatch")

    def test_cursor_and_geometry_mismatches_do_not_pass(self):
        for field, value in (("cpr", [2, 4]), ("geometry", {"rows": 4, "cols": 10})):
            with self.subTest(field=field):
                actual = receipt()
                actual[field] = value
                self.assertEqual(runner.compare(self.case, receipt(), actual)["status"], "mismatch")

    def test_missing_or_failed_oracle_never_passes(self):
        for expected in (None, {}, {"status": "error", "copy_hex": receipt()["copy_hex"]}):
            with self.subTest(expected=expected):
                self.assertEqual(runner.compare(self.case, expected, receipt())["status"], "blocked")

    def test_missing_or_failed_adapter_never_passes(self):
        for actual in (None, {"status": "not_run"}, {"status": "error", "copy_hex": receipt()["copy_hex"]}):
            with self.subTest(actual=actual):
                self.assertEqual(runner.compare(self.case, receipt(), actual)["status"], "blocked")

    def test_invalid_hex_is_rejected(self):
        broken = receipt()
        broken["copy_hex"] = "not-hex"
        with self.assertRaises(ValueError):
            runner.compare(self.case, receipt(), broken)


class ExplicitReflowContract(unittest.TestCase):
    def setUp(self):
        self.case = corpus()["cases"][0]
        self.case["comparison"] = "reflow-policy"
        self.case["reflow_contract"] = {
            "logical_utf8": "abcdefghij", "selection_utf8": "abcdefghij",
            "scope": "retained-text-width-roundtrip",
        }

    def test_correct_independent_retained_invariant_records_policy_difference(self):
        result = runner.compare(self.case, receipt("abcde\nfghij"), receipt("abcdefghij"),
                                reflow=True, retained=b"abcdefghij".hex())
        self.assertEqual(result["status"], "policy_difference")
        self.assertTrue(result["invariant_pass"])

    def test_wrong_or_missing_retained_text_is_not_policy_difference(self):
        for retained in (None, b"abcde".hex(), b"abcdefghij ".hex()):
            with self.subTest(retained=retained):
                result = runner.compare(self.case, receipt("abcde\nfghij"), receipt("abcdefghij"),
                                        reflow=True, retained=retained)
                self.assertEqual(result["status"], "mismatch")
                self.assertFalse(result["invariant_pass"])

    def test_reflow_flag_cannot_exempt_an_ordinary_xterm_case(self):
        self.case["comparison"] = "xterm398"
        result = runner.compare(self.case, receipt("abc"), receipt("different"),
                                reflow=True, retained=b"abcdefghij".hex())
        self.assertEqual(result["status"], "mismatch")

    def test_correct_retained_text_cannot_hide_wrong_selection_bytes(self):
        result = runner.compare(self.case, receipt("abcde\nfghij"), receipt("wrong copy"),
                                reflow=True, retained=b"abcdefghij".hex())
        self.assertEqual(result["status"], "mismatch")

    def test_combining_selection_invariant_is_also_byte_exact(self):
        self.case["reflow_contract"]["selection_utf8"] = "e\u0301"
        result = runner.compare(self.case, receipt("e\u0301"), receipt("\u00e9"),
                                reflow=True, retained=b"abcdefghij".hex())
        self.assertEqual(result["status"], "mismatch")

    def test_physical_backend_must_still_match_xterm_on_a_reflow_case(self):
        result = runner.compare(self.case, receipt("abc"), receipt("different"),
                                reflow=False, retained=b"abcdefghij".hex())
        self.assertEqual(result["status"], "mismatch")


class CorpusIntegrity(unittest.TestCase):
    def test_published_corpus_is_valid_and_has_no_xterm_window_endpoint_overflow(self):
        data = json.loads((HERE / "corpus.json").read_bytes())
        runner.validate_corpus(data)
        for case in data["cases"]:
            rows, cols = case["rows"], case["cols"]
            for operation in case["operations"]:
                if "resize" in operation:
                    rows, cols = operation["resize"]
            for point in (case["selection"]["start"], case["selection"]["end"]):
                self.assertTrue(0 <= point[0] < rows and 0 <= point[1] <= cols, (case["id"], point))

    def test_unknown_schema_rejected(self):
        data = corpus()
        data["schema_version"] = 2
        with self.assertRaises(ValueError):
            runner.validate_corpus(data)

    def test_duplicate_case_ids_rejected(self):
        data = corpus()
        data["cases"].append(copy.deepcopy(data["cases"][0]))
        with self.assertRaises(ValueError):
            runner.validate_corpus(data)

    def test_unknown_comparison_and_operations_rejected(self):
        for mutate in (lambda c: c.update(comparison="auto"),
                       lambda c: c.update(operations=[{"execute": "printf surprise"}])):
            data = corpus()
            mutate(data["cases"][0])
            with self.assertRaises(ValueError):
                runner.validate_corpus(data)

    def test_missing_reflow_invariant_rejected(self):
        data = corpus()
        data["cases"][0]["comparison"] = "reflow-policy"
        with self.assertRaises(ValueError):
            runner.validate_corpus(data)

    def test_absent_required_category_rejected(self):
        data = corpus()
        data["required_categories"].append("resize")
        with self.assertRaises(ValueError):
            runner.validate_corpus(data)

    def test_outside_final_geometry_after_resize_rejected(self):
        data = corpus()
        data["cases"][0]["operations"].append({"resize": [2, 2]})
        with self.assertRaises(ValueError):
            runner.validate_corpus(data)

    def test_unsafe_artifact_case_name_rejected(self):
        data = corpus()
        data["cases"][0]["id"] = "../oracle.json"
        with self.assertRaises(ValueError):
            runner.validate_corpus(data)


class RecordedOracleIntegrity(unittest.TestCase):
    def read(self, report, data=None):
        data = data or corpus()
        with tempfile.TemporaryDirectory(prefix="copy-oracle-integrity-") as temporary:
            root = Path(temporary)
            location = root / "recorded/oracle-whole"
            location.mkdir(parents=True)
            (location / "oracle.json").write_text(json.dumps(report))
            args = SimpleNamespace(fragmentation=["whole"], oracle="recorded", oracle_dir=root / "recorded")
            return runner.oracle_receipts(args, data, root / "output")["whole"]

    def assert_blocked(self, report):
        self.assertEqual(self.read(report).get("status"), "blocked")

    def test_exact_matching_report_is_retained(self):
        report = oracle_report(corpus())
        self.assertEqual(self.read(report)["records"], report["records"])

    def test_wrong_corpus_hash_version_or_fragmentation_rejected(self):
        for field, value in (("corpus_sha256", "b" * 64), ("fragmentation", "byte")):
            with self.subTest(field=field):
                report = oracle_report(corpus())
                report[field] = value
                self.assert_blocked(report)
        report = oracle_report(corpus())
        report["oracle"]["version"] = "XTerm(379)"
        self.assert_blocked(report)

    def test_missing_duplicate_and_unknown_cases_rejected(self):
        for records in ([], [receipt(), receipt()], [receipt(identity="unknown-case")]):
            with self.subTest(records=records):
                report = oracle_report(corpus())
                report["records"] = records
                self.assert_blocked(report)

    def test_unknown_oracle_schema_rejected(self):
        report = oracle_report(corpus())
        report["schema_version"] = 2
        self.assert_blocked(report)

    def test_observed_label_without_required_receipt_data_rejected(self):
        for field in ("copy_hex", "cpr", "geometry"):
            with self.subTest(field=field):
                report = oracle_report(corpus())
                del report["records"][0][field]
                self.assert_blocked(report)

    def test_malformed_receipt_values_rejected(self):
        for field, value in (("copy_hex", "broken"), ("cpr", [0, 4]),
                             ("geometry", {"rows": 4, "cols": 10})):
            with self.subTest(field=field, value=value):
                report = oracle_report(corpus())
                report["records"][0][field] = value
                self.assert_blocked(report)

    def test_different_selection_or_delivery_record_rejected(self):
        for field, value in (("selection", {"start": [0, 1], "end": [0, 3]}),
                             ("fragmentation", "byte")):
            with self.subTest(field=field):
                report = oracle_report(corpus())
                report["records"][0][field] = value
                self.assert_blocked(report)


if __name__ == "__main__":
    unittest.main()
