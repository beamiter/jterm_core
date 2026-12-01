#!/usr/bin/env python3
"""Verify content and path guards for Appendix A receipt artifacts."""
import hashlib
from pathlib import Path
import runpy
import tempfile
import unittest

verify_artifacts = runpy.run_path(
    str(Path(__file__).with_name("terminal-plan-catalog.py"))
)["verify_artifacts"]


class ArtifactTests(unittest.TestCase):
    def test_checks_raw_bytes_and_rejects_tampering(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            log = root / "native.log"
            log.write_bytes(b"original native output")
            receipt = {"artifacts": [
                {"path": log.name, "sha256": hashlib.sha256(log.read_bytes()).hexdigest()},
            ]}
            self.assertEqual(verify_artifacts(receipt, root), 1)
            log.write_bytes(b"different native output")
            with self.assertRaisesRegex(ValueError, "digest mismatch"):
                verify_artifacts(receipt, root)

    def test_relative_symlink_cannot_point_outside_evidence_root(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            outside = root / "outside.log"
            outside.write_bytes(b"outside")
            evidence = root / "evidence"
            evidence.mkdir()
            (evidence / "native.log").symlink_to(outside)
            receipt = {"artifacts": [
                {"path": "native.log", "sha256": hashlib.sha256(outside.read_bytes()).hexdigest()},
            ]}
            with self.assertRaisesRegex(ValueError, "outside the evidence root"):
                verify_artifacts(receipt, evidence)


if __name__ == "__main__":
    unittest.main()
