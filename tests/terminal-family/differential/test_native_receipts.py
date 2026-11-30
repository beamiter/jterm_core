#!/usr/bin/env python3
"""Portable native evidence integrity controls, not native execution evidence."""
import copy
import unittest

from native_frontend import validate_recorded_report


def fixture():
    corpus = {
        "schema_version": 1,
        "cases": [{"id": "utf8-after-resize", "rows": 2, "cols": 4,
                   "operations": [{"write": "e\u0301界"}, {"resize": [3, 6]}],
                   "selection": {"start": [0, 0], "end": [0, 3]}}],
    }
    report = {
        "schema_version": 1, "frontend": "ember", "fragmentation": "byte",
        "mode": "published-locked", "status": "observed", "exit_code": 0,
        "timed_out": False, "executed_exactly_one_test": True,
        "private_manifest_and_lock_unchanged": True,
        "source": {"commit": "1" * 40, "dirty": False,
                   "files_sha256": {"Cargo.toml": "2" * 64, "Cargo.lock": "3" * 64}},
        "probe_sha256": "4" * 64, "corpus_sha256": "5" * 64,
        "cargo_log_sha256": "6" * 64, "observations_sha256": "7" * 64,
        "cargo_log": "/another-machine/unavailable.log",
        "observations_file": "/another-machine/unavailable.jsonl",
        "results": [{"id": "utf8-after-resize", "status": "observed",
                     "fragmentation": "byte", "request_selection": copy.deepcopy(corpus["cases"][0]["selection"]),
                     "copy_hex": "e\u0301界".encode().hex(), "copy_utf8_bytes": len("e\u0301界".encode()),
                     "rows": 3, "cols": 6, "cursor": [0, 3], "pending_wrap": False,
                     "history_rows": 0, "screen": "primary",
                     "grid_text": ["e界   ", "      ", "      "],
                     "row_wrapped": [False, False, False]}],
    }
    return corpus, report


class NativeReceiptIntegrity(unittest.TestCase):
    def test_portable_valid_receipt_does_not_require_original_paths(self):
        corpus, report = fixture()
        validate_recorded_report(report, corpus, "ember", "byte")

    def test_consistent_whole_delivery_is_valid(self):
        corpus, report = fixture()
        report["fragmentation"] = report["results"][0]["fragmentation"] = "whole"
        validate_recorded_report(report, corpus, "ember", "whole")

    def test_blocked_and_harness_error_stay_diagnostic(self):
        corpus, _ = fixture()
        for status in ("blocked", "harness_error"):
            report = {"schema_version": 1, "frontend": "ember", "fragmentation": "byte",
                      "mode": "published-locked", "status": status, "results": []}
            validate_recorded_report(report, corpus, "ember", "byte")

    def test_invalid_report_headers_are_rejected(self):
        for field, value in (("schema_version", 2), ("schema_version", True), ("frontend", "frost"),
                             ("fragmentation", "whole"), ("mode", "explicit-candidate-family"),
                             ("status", "passed")):
            with self.subTest(field=field, value=value):
                corpus, report = fixture()
                report[field] = value
                with self.assertRaises(ValueError):
                    validate_recorded_report(report, corpus, "ember", "byte")

    def test_success_cannot_hide_failed_or_unverified_execution(self):
        for field, value in (("exit_code", 1), ("exit_code", False), ("timed_out", True),
                             ("executed_exactly_one_test", False), ("private_manifest_and_lock_unchanged", False)):
            with self.subTest(field=field):
                corpus, report = fixture()
                report[field] = value
                with self.assertRaises(ValueError):
                    validate_recorded_report(report, corpus, "ember", "byte")

    def test_absent_success_metadata_is_rejected(self):
        for field in ("exit_code", "timed_out", "executed_exactly_one_test", "private_manifest_and_lock_unchanged",
                      "probe_sha256", "corpus_sha256", "cargo_log_sha256", "observations_sha256"):
            with self.subTest(field=field):
                corpus, report = fixture()
                del report[field]
                with self.assertRaises(ValueError):
                    validate_recorded_report(report, corpus, "ember", "byte")

    def test_both_exact_source_file_hash_keys_are_required(self):
        for files in ({}, {"Cargo.toml": "2" * 64}, {"Cargo.lock": "3" * 64},
                      {"Cargo.toml": "2" * 64, "Cargo.lock": "3" * 64, "extra": "4" * 64}):
            with self.subTest(files=files):
                corpus, report = fixture()
                report["source"]["files_sha256"] = files
                with self.assertRaises(ValueError):
                    validate_recorded_report(report, corpus, "ember", "byte")

    def test_invalid_source_identity_is_rejected(self):
        for field, value in (("dirty", True), ("dirty", None), ("commit", "1234567")):
            with self.subTest(field=field):
                corpus, report = fixture()
                report["source"][field] = value
                with self.assertRaises(ValueError):
                    validate_recorded_report(report, corpus, "ember", "byte")

    def test_missing_duplicate_and_unknown_cases_are_rejected(self):
        for change in (lambda rows: [], lambda rows: rows + copy.deepcopy(rows),
                       lambda rows: [{**rows[0], "id": "other-case"}]):
            corpus, report = fixture()
            report["results"] = change(report["results"])
            with self.assertRaises(ValueError):
                validate_recorded_report(report, corpus, "ember", "byte")

    def test_header_cannot_mask_wrong_per_row_delivery_or_selection(self):
        for field, value in (("fragmentation", "whole"),
                             ("request_selection", {"start": [0, 1], "end": [0, 3]}),
                             ("status", "runtime_error")):
            with self.subTest(field=field):
                corpus, report = fixture()
                report["results"][0][field] = value
                with self.assertRaises(ValueError):
                    validate_recorded_report(report, corpus, "ember", "byte")

    def test_final_geometry_is_checked_after_all_resizes(self):
        for field, value in (("rows", 2), ("cols", 4), ("rows", True)):
            with self.subTest(field=field):
                corpus, report = fixture()
                report["results"][0][field] = value
                with self.assertRaises(ValueError):
                    validate_recorded_report(report, corpus, "ember", "byte")

    def test_invalid_hex_utf8_and_character_count_as_byte_count_are_rejected(self):
        for field, value in (("copy_hex", "oops"), ("copy_hex", "e"), ("copy_hex", "ff"),
                             ("copy_utf8_bytes", len("e\u0301界"))):
            with self.subTest(field=field, value=value):
                corpus, report = fixture()
                report["results"][0][field] = value
                with self.assertRaises(ValueError):
                    validate_recorded_report(report, corpus, "ember", "byte")

    def test_missing_fragmentation_comparison_fields_are_rejected(self):
        for field in ("cursor", "pending_wrap", "history_rows", "screen", "grid_text", "row_wrapped"):
            with self.subTest(field=field):
                corpus, report = fixture()
                del report["results"][0][field]
                with self.assertRaises(ValueError):
                    validate_recorded_report(report, corpus, "ember", "byte")

    def test_truncated_grid_or_wrap_metadata_is_rejected(self):
        for field in ("grid_text", "row_wrapped"):
            corpus, report = fixture()
            report["results"][0][field].pop()
            with self.assertRaises(ValueError):
                validate_recorded_report(report, corpus, "ember", "byte")

    def test_reused_binary_keeps_original_build_hashes(self):
        corpus, report = fixture()
        report.update(execution_kind="reused_verified_test_binary", test_binary_sha256="8" * 64,
                      build_receipt={"sha256": "9" * 64, "execution_log_sha256": "a" * 64,
                                     "new_cargo_build": False, "path": "/another-machine/build.json"})
        validate_recorded_report(report, corpus, "ember", "byte")
        del report["build_receipt"]["execution_log_sha256"]
        with self.assertRaises(ValueError):
            validate_recorded_report(report, corpus, "ember", "byte")


if __name__ == "__main__":
    unittest.main()
