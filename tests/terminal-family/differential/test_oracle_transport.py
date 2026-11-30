import copy
import unittest

from verify_oracle_transport import compare_reports


class TransportEvidenceIntegrity(unittest.TestCase):
    def setUp(self):
        self.report = {"schema_version": 1, "fragmentation": "whole",
            "oracle": {"version": "XTerm(398)"}, "corpus_sha256": "a" * 64,
            "records": [{"id": "control", "status": "observed", "fragmentation": "whole",
                "copy_hex": "61cc81", "cpr": [1, 2], "geometry": {"rows": 4, "cols": 8},
                "selection": {"start": [0, 0], "end": [0, 1]}}]}

    def test_identical_receipts_pass(self):
        self.assertEqual(compare_reports(self.report, copy.deepcopy(self.report), "whole")[0]["status"], "pass")

    def test_canonical_equivalence_does_not_replace_bytes(self):
        after = copy.deepcopy(self.report)
        after["records"][0]["copy_hex"] = "c3a1"
        row = compare_reports(self.report, after, "whole")[0]
        self.assertEqual(row["status"], "mismatch")
        self.assertIn("copy_hex", row["differences"])

    def test_geometry_and_selection_differences_remain_visible(self):
        after = copy.deepcopy(self.report)
        after["records"][0].update(cpr=[2, 1], geometry={"rows": 4, "cols": 9},
            selection={"start": [0, 0], "end": [0, 2]})
        self.assertEqual(set(compare_reports(self.report, after, "whole")[0]["differences"]),
                         {"cpr", "geometry", "selection"})

    def test_missing_receipt_cannot_pass(self):
        after = copy.deepcopy(self.report)
        after["records"][0]["status"] = "error"
        with self.assertRaises(ValueError):
            compare_reports(self.report, after, "whole")

    def test_different_corpus_cannot_pass(self):
        after = copy.deepcopy(self.report)
        after["corpus_sha256"] = "b" * 64
        with self.assertRaises(ValueError):
            compare_reports(self.report, after, "whole")

    def test_mutually_missing_metadata_cannot_pass(self):
        del self.report["records"][0]["geometry"]
        with self.assertRaises(ValueError):
            compare_reports(self.report, copy.deepcopy(self.report), "whole")


if __name__ == "__main__":
    unittest.main()
