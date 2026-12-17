"""Protect the per-packet witness and the paired reader measurements."""
from copy import deepcopy
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest
from unittest.mock import patch

BENCH = runpy.run_path(str(Path(__file__).with_name("observe-panel.py")))


class ObservationChecks(unittest.TestCase):
    data = b"X" * 4096

    def fixture(self):
        def output(args, timeout):
            _, _, repeats, mode, step = args
            if mode == "witness":
                return b"same reference"
            packets = int(repeats)
            count = 0 if mode == "feed" else packets // int(step)
            p50, p95 = (50, 70) if count else (0, 0)
            return f"M 200 150 {packets} {count} {p50} {p95} 0\nstate".encode()

        with tempfile.TemporaryDirectory() as directory, patch.object(
                subprocess, "check_output", side_effect=output):
            return BENCH["compare"]("case", self.data, Path(directory) / "input",
                                    ["old", "new"], 1, 2)

    def checked(self, case):
        return list(BENCH["check_item"](case, self.data, 1, 2))

    def test_captures_keep_complete_pty_streams_and_cover_the_longest_stride(self):
        source = runpy.run_path(str(Path(__file__).with_name("styled-captures.py")))
        inputs = BENCH["workloads"]("captures")
        self.assertEqual(list(inputs), list(source["CAPTURES"]))
        for name, stream in inputs.items():
            raw, _ = source["payload"](name)
            self.assertGreaterEqual(len(stream), 128 * 1024)
            self.assertEqual(stream, raw * (len(stream) // len(raw)))
        with self.assertRaises(ValueError):
            BENCH["workloads"]("unknown")

    def test_witness_mismatch_prevents_every_timed_run(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(
                subprocess, "check_output", side_effect=[b"first", b"second"]) as call:
            with self.assertRaisesRegex(ValueError, "witness mismatch"):
                BENCH["compare"]("case", self.data, Path(directory) / "input",
                                 ["old", "new"], 1, 2)
        self.assertEqual(call.call_count, 2)

    def test_read_counts_order_and_output_are_checked_in_every_pair(self):
        case = self.fixture()
        self.assertEqual(len(self.checked(case)), len(BENCH["PROFILES"]))
        for field, invalid in (("packets", 2), ("observations", 16), ("state_sha256", "other"),
                               ("total", 1), ("cpu_ns", 0), ("p50_ns", 200), ("p95_ns", 0)):
            broken = deepcopy(case)
            broken["results"][1]["samples"][1]["candidate"][field] = invalid
            with self.subTest(field=field), self.assertRaises(ValueError):
                self.checked(broken)
        case["results"][-1]["samples"][0]["order"].reverse()
        with self.assertRaisesRegex(ValueError, "incorrect order"):
            self.checked(case)

    def test_missing_measurement_or_bad_header_is_rejected(self):
        case = self.fixture()
        case["results"][-1]["samples"].pop()
        with self.assertRaisesRegex(ValueError, "missing paired trial"):
            self.checked(case)
        case["results"].pop()
        with self.assertRaisesRegex(ValueError, "incomplete profiles"):
            self.checked(case)
        for record in (b"M 12\nbody", b"M 1 1 1 0 0 0 0\n", b"changed\nbody"):
            with self.subTest(header=record), self.assertRaises(ValueError):
                BENCH["read_record"](record)


if __name__ == "__main__":
    unittest.main()
