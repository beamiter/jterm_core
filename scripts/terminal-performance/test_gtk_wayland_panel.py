import json
import runpy
import unittest
from copy import deepcopy
from pathlib import Path

P = runpy.run_path(str(Path(__file__).with_name("gtk-wayland-panel.py")))
WESTON = "EGL vendor: NVIDIA\nGL vendor: NVIDIA Corporation\nGL renderer: NVIDIA Example\npresentation clock: CLOCK_MONOTONIC_RAW, id 4"
GL = "Vendor: NVIDIA Corporation\nGLSL version: 4.60 NVIDIA"


def fixture():
    log = "mapped-renderer GskGLRenderer MonotonicRaw 55 155\n" + GL + "\n"
    log += "\n".join(
        f"mapped-sample {i} {100 * i + 1} {100 * i + 3} {100 * i + 6} {100 * i + 10} 16666666 0"
        for i in range(60)
    )
    log += (
        "\ntest "
        + P["TEST"]
        + " ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored;"
    )
    row = P["parse"](log, WESTON, "gl")
    return {
        "scope": "virtual_headless_output",
        "renderer": "gl",
        "binary": "a" * 64,
        "trials": 1,
        "runs": [row],
    }


class MappedTests(unittest.TestCase):
    def test_stages_and_warmups(self):
        summary = P["verify"](fixture())
        self.assertEqual(summary["echo"]["total"], {"p50_ns": 9, "p95_ns": 9})
        self.assertEqual(summary["han_append"]["ready_to_snapshot"]["p50_ns"], 3)
        self.assertNotIn("/tmp", json.dumps(fixture()))

    def test_reject_mixed_grid_or_clock_across_trials(self):
        report = fixture()
        report["trials"] = 2
        other = deepcopy(report["runs"][0])
        report["runs"].append(other)
        P["verify"](report)
        other["grid"][1] -= 1
        other["sha256"] = P["digest"]({k: v for k, v in other.items() if k != "sha256"})
        with self.assertRaisesRegex(ValueError, "changed"):
            P["verify"](report)

    def test_refresh_and_split_stage_observations(self):
        report = fixture()
        report["mode"] = "split"
        report["refresh_mhz"] = 120000
        row = report["runs"][0]
        for sample in row["samples"]:
            sample[5] = 8333333
        # after-paint may be observed after the presentation timestamp.
        row["mode"] = "split"
        row["stages"] = [
            [i, sample[4] + 1, 2, 1] for i, sample in enumerate(row["samples"])
        ]
        row["sha256"] = P["digest"]({k: v for k, v in row.items() if k != "sha256"})
        summary = P["verify"](report)
        self.assertEqual(summary["echo"]["after_paint_to_presented"]["p50_ns"], -1)
        self.assertEqual(
            summary["echo"]["extra_preparations"]["intermediate_total"], 50
        )
        report["mode"] = "normal"
        with self.assertRaisesRegex(ValueError, "mode"):
            P["verify"](report)
        report["mode"] = "split"
        report["refresh_mhz"] = 60000
        with self.assertRaisesRegex(ValueError, "refresh"):
            P["verify"](report)
        report["refresh_mhz"] = 120000
        row["stages"].pop()
        row["sha256"] = P["digest"]({k: v for k, v in row.items() if k != "sha256"})
        with self.assertRaisesRegex(ValueError, "stage"):
            P["verify"](report)

    def test_burst_and_stream_batches_and_totals(self):
        for mode, keys in (("burst", 3), ("stream", 1)):
            data = fixture()
            data["mode"] = mode
            row = data["runs"][0]
            row["mode"] = mode
            row["stages"] = [[r[0], r[3] + 1, 0, 0] for r in row["samples"]]
            offset = 1 if mode == "burst" else 0
            row["batches"] = [
                [r[0], r[1] + offset, keys, 4, 2, 3] for r in row["samples"]
            ]

            def seal(row=row):
                row["sha256"] = P["digest"](
                    {k: v for k, v in row.items() if k != "sha256"}
                )

            seal()
            result = P["verify"](data)
            self.assertEqual(
                result["echo"]["last_input_to_presented"]["p50_ns"], 9 - offset
            )
            self.assertEqual(
                result["echo"]["batch_work"],
                {
                    "keys": 25 * keys,
                    "captures": 100,
                    "replacements": 50,
                    "consumed": 75,
                },
            )
            pristine = deepcopy(row["batches"])
            for issue in (
                "missing",
                "order",
                "keys",
                "time",
                "last_input",
                "count",
                "no_capture",
                "no_delivery",
                "excess_delivery",
                "negative",
                "boolean",
            ):
                row["batches"] = deepcopy(pristine)
                if issue == "missing":
                    row["batches"].pop()
                if issue == "order":
                    row["batches"][:2] = row["batches"][:2][::-1]
                if issue == "keys":
                    row["batches"][0][2] += 1
                if issue == "time":
                    row["batches"][0][1] = row["samples"][0][2] + 1
                if issue == "last_input":
                    row["batches"][0][1] = row["samples"][0][1] + (1 - offset)
                if issue == "count":
                    row["batches"][0][4] = 5
                if issue == "no_capture":
                    row["batches"][0][3:] = [0, 0, 1]
                if issue == "no_delivery":
                    row["batches"][0][5] = 0
                if issue == "excess_delivery":
                    row["batches"][0][5] = 4
                if issue == "negative":
                    row["batches"][0][3] = -1
                if issue == "boolean":
                    row["batches"][0][3] = True
                seal()
                with (
                    self.subTest(mode=mode, issue=issue),
                    self.assertRaises(ValueError),
                ):
                    P["verify"](data)

    def test_reject_corruption_and_invalid_receipts(self):
        for issue in (
            "digest",
            "missing",
            "order",
            "time",
            "clock",
            "flags",
            "scope",
            "hardware",
        ):
            data = deepcopy(fixture())
            row = data["runs"][0]
            if issue == "digest":
                row["samples"][0][1] += 1
            if issue == "missing":
                row["samples"].pop()
            if issue == "order":
                row["samples"][0][0] = 1
            if issue == "time":
                row["samples"][0][3] = 1000
            if issue == "clock":
                row["clock"] = "Monotonic"
            if issue == "flags":
                row["samples"][0][-1] = 16
            if issue == "scope":
                data["scope"] = "physical"
            if issue == "hardware":
                row["compositor"][2] = "GL renderer: llvmpipe"
            if issue != "digest":
                row["sha256"] = P["digest"](
                    {k: v for k, v in row.items() if k != "sha256"}
                )
            with self.subTest(issue=issue), self.assertRaises(ValueError):
                P["verify"](data)


if __name__ == "__main__":
    unittest.main()
