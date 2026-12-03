"""Replay the retained native Wayland input recording and reject weak evidence."""

import json
from pathlib import Path
import runpy
import tarfile
import tempfile
import unittest


HERE = Path(__file__).resolve().parent
VERIFY = runpy.run_path(str(HERE / "e03-verify-wayland-markers.py"))["verify"]
RECORDING = (
    HERE.parents[1] / "docs/terminal-plan/evidence/"
    "e03-forge-native-key-feedback-2026-12-01.tar.gz"
)
FILES = (
    "identity.json", "launch.json", "pty-owner.json", "input-dispatch.json",
    "vt-output.json", "application.log", "protocol.jsonl", "gdk-timings.jsonl",
)


class RecordedPresentationTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.recording = Path(directory.name)
        with tarfile.open(RECORDING, "r:gz") as archive:
            for name in FILES:
                with archive.extractfile(f"run/{name}") as source:
                    (self.recording / name).write_bytes(source.read())

    def synthetic_hardware_feedback(self):
        protocol = [json.loads(line) for line in
                    (self.recording / "protocol.jsonl").read_text().splitlines()]
        for row in protocol:
            if row["class"] == "wp_presentation_feedback" and row["name"] == "presented":
                row["args"][-1] = 0x6
        return protocol

    def test_recorded_feedback_reports_output_latency_without_hardware_credit(self):
        report = VERIFY(self.recording)
        self.assertEqual(len(report["inputs"]), 3)
        for statistics in report["output_statistics"]:
            rows = [item for item in report["inputs"]
                    if item["output_object"] == statistics["output_object"]]
            self.assertEqual(statistics["samples"], len(rows))
            self.assertEqual(statistics["hardware_timing_samples"], 0)
            self.assertEqual(
                statistics["requested_to_presented"]["p95_ns"],
                max(item["presented_ns"] - item["requested_ns"] for item in rows),
            )
        with self.assertRaisesRegex(ValueError, "missing hardware timestamp or completion"):
            VERIFY(self.recording, require_hardware_timing=True)

    def test_synthetic_hardware_flags_require_both_bits_and_valid_marker_pixels(self):
        protocol = self.synthetic_hardware_feedback()
        report = VERIFY(self.recording, protocol=protocol, require_hardware_timing=True)
        self.assertEqual(sum(row["hardware_timing_samples"] for row in report["output_statistics"]), 3)
        self.assertTrue(all(item["refresh_ns"] == 0 for item in report["inputs"]))

        for row in protocol:
            if row["class"] == "wp_presentation_feedback" and row["name"] == "presented":
                row["args"][-1] = 0x4
        with self.assertRaisesRegex(ValueError, "missing hardware timestamp or completion"):
            VERIFY(self.recording, protocol=protocol, require_hardware_timing=True)

        protocol = self.synthetic_hardware_feedback()
        marker = int(report["inputs"][0]["marker"], 16)
        target = next(row for row in protocol if row.get("marker") == marker)
        target["sample_bgr"][0] = [250 - channel for channel in target["sample_bgr"][0]]
        with self.assertRaisesRegex(ValueError, "does not encode the expected marker"):
            VERIFY(self.recording, protocol=protocol, require_hardware_timing=True)


if __name__ == "__main__":
    unittest.main()
