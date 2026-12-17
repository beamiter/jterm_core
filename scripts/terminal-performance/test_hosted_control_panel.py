"""Keep timing samples behind the hosted projection checks."""
from pathlib import Path
from copy import deepcopy
import runpy
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

PANEL = runpy.run_path(str(Path(__file__).with_name("hosted-control-panel.py")))
CHECK = runpy.run_path(str(Path(__file__).with_name("check-hosted-panel.py")))


def output(first="x", elapsed=10, pending=0):
    rows = [f"R {n} {first.encode().hex() if n == 0 else ''}" for n in range(40)]
    return (f"M {elapsed} 9 0 1 0 120 40\nP {pending}\n" + "\n".join(rows) + "\n").encode()


class HostedControlPanel(unittest.TestCase):
    def test_inputs_are_stable_distinct_and_cover_wrap_boundaries(self):
        cases = list(PANEL["cases"]("all"))
        self.assertEqual(len({name for name, _, _ in cases}), len(cases))
        self.assertEqual(cases, list(PANEL["cases"]("all")))
        data = {name: payload for name, payload, _ in cases}
        self.assertEqual(len(data["wrap-plain"]) % 120, 0)
        self.assertEqual(data["wrap-plain"] + b"Q", data["wrap-follow"])
        self.assertIn(b"\r\n", data["short-ascii"])
        accents = list(PANEL["cases"]("accents"))
        self.assertEqual(len(accents), 10)
        for name, sequence, saved in accents:
            self.assertEqual(saved, name.endswith("history"))
            self.assertEqual(sequence.startswith(b"\x1b[H"), not saved)
            self.assertEqual(sequence.count(b"\r\n"), 6 * 39)
        for _, data, history in PANEL["cases"]("commands"):
            self.assertTrue(history)
            self.assertIn(b"133;C;", data)
            self.assertIn(b"133;D;", data)

    def test_cursor_suite_has_reproducible_edits_without_scrolling(self):
        cases = list(PANEL["cases"]("cursor"))
        self.assertEqual(cases, list(PANEL["cases"]("cursor")))
        self.assertTrue(all(not history and b"\n" not in data for _, data, history in cases))
        streams = {name: data for name, data, _ in cases}
        self.assertEqual(streams["cursor-sparse"].count(b"H"), 2048)
        self.assertEqual(streams["cursor-relative"].count(b"\x1b[1D"), 2048)
        self.assertEqual(streams["cursor-dashboard"].count(b"\x1b[K"), 2048)
        han = streams["cursor-extended-han"].decode()
        self.assertEqual(sum(ord(char) >= 0x20000 for char in han), 256 * 24)

    def test_edits_change_rows_and_values_without_newlines(self):
        cases = list(PANEL["cases"]("edits"))
        self.assertEqual(cases, list(PANEL["cases"]("edits")))
        self.assertEqual(len(cases), 5)
        for name, payload, history in cases:
            self.assertFalse(history)
            self.assertNotIn(b"\n", payload)
            self.assertIn(b"00000", payload)
            self.assertIn(b"07919", payload)
            self.assertIn(b"\x1b[38;", payload)
            self.assertEqual(len(payload.split(b"H")), 1025)
        self.assertIn("e\u0301".encode(), dict((n, p) for n, p, _ in cases)["edits-wide"])

    def test_log_controls_vary_bytes_and_rendition_independently(self):
        streams = {name: data.splitlines() for name, data, _ in PANEL["cases"]("logs")}
        self.assertTrue(all(len(lines) == 512 for lines in streams.values()))
        for size in (1, 2, 4, 8):
            self.assertEqual(len(set(streams[f"mixed-1-{size}"])), size)
        self.assertEqual(len(set(streams["rotating-sixteen"])), 16)
        self.assertEqual(len(set(streams["variable-lines"])), 512)
        self.assertEqual(len(set(streams["variable-pen"])), 251)
        self.assertEqual(len({line.split(b"m", 1)[1] for line in streams["variable-pen"]}), 1)

    def test_suffix_rebases_heads_and_style_before_comparing(self):
        state = dict(cursor=[0, 1], history_rows=2, rows=1, columns=5,
                     row_text=["old", "new", "live"], nonblank_column_heads=[[0, 1, "o"], [2, 2, "l"]])
        extra = dict(nonblank_styles=[[0, 1, 2], [2, 2, 3]], background_columns=[[1, 0, 1]])
        selected = PANEL["suffix"](state, extra, 1)
        self.assertEqual(selected["row_text"], ["new", "live"])
        self.assertEqual(selected["nonblank_column_heads"], [[1, 2, "l"]])
        self.assertEqual(selected["nonblank_styles"], [[1, 2, 3]])
        self.assertEqual(selected["background_columns"], [[0, 0, 1]])
        gtk = PANEL["suffix"](state, {}, 1, False)
        self.assertFalse(PANEL["compare"](selected, gtk))
        changed = {**selected, "background_columns": []}
        self.assertIn("background_columns", PANEL["compare"](selected, changed))
        with self.assertRaises(ValueError):
            PANEL["suffix"](state, {}, 3)

    def exercise(self, responses, peer=False):
        names = ["baseline", "candidate"] + (["libvte"] if peer else [])
        options = SimpleNamespace(mib=1, tracked=False, transcript=False, columns=120, rows=40, trials=1,
                                  match_history=False)
        with tempfile.TemporaryDirectory() as tmp, patch.object(subprocess, "check_output", side_effect=responses):
            return PANEL["measure"]("test", b"X", 0, {n: n for n in names},
                                    options, Path(tmp) / "data")

    def test_baseline_change_or_nondeterministic_trial_aborts(self):
        with self.assertRaisesRegex(ValueError, "projections differ"):
            self.exercise([output(), output(pending=1)])
        with self.assertRaisesRegex(ValueError, "state changed"):
            self.exercise([output(), output(), output(elapsed=90), output("z")])

    def test_custom_grid_rejects_mismatched_rows_and_peer_widths(self):
        parse = PANEL["PROJECTION"]["parse"]
        image = output().decode().replace("120 40", "182 50")
        image += "".join(f"R {n} \n" for n in range(40, 50))
        self.assertEqual(parse(image, columns=182, height=50)[1]["rows"], 50)
        for cols, height in [(120, 50), (182, 40)]:
            with self.assertRaisesRegex(ValueError, "requested grid"):
                parse(image, columns=cols, height=height)

    def test_nonstandard_width_requires_matching_grid_and_unique_anchor_ids(self):
        data = output().decode().replace("120 40", "192 40")
        anchors = "".join(f"A {n} {n + 1}\n" for n in range(40))
        parse = PANEL["PROJECTION"]["parse"]
        with self.assertRaises(ValueError):
            parse(data)
        _, state, extra = parse(data + anchors, columns=192)
        self.assertEqual(state["columns"], 192)
        self.assertEqual(extra["transcript"][-1], [39, 40])
        with self.assertRaisesRegex(ValueError, "transcript"):
            parse(data + anchors.replace("A 39 40", "A 39 1"), columns=192)

    def test_peer_disagreement_preserves_difference_and_excludes_ratio(self):
        result = self.exercise([output(), output(), output("z")] * 2, peer=True)
        self.assertEqual(result["candidate_cpu_ratios"], {"baseline": 1})
        fields = result["engines"]["libvte"]["differences"]
        self.assertEqual(fields["row_text"], {"index": 0, "candidate": "x", "peer": "z"})

    def test_receipt_checker_recomputes_rates_match_gates_and_schedule(self):
        case = self.exercise([output(), output(), output("z")] * 2, peer=True)
        report = dict(binaries=list(case["engines"]), columns=120, rows=40, saved_rows=0, mib=1,
                      transcript=False, trials=1)
        check = CHECK["check_case"]
        self.assertEqual(check(case, report, b"X", False), {"baseline": 1})
        for field in ("order", "digest", "rate", "gate", "ratio"):
            edited = deepcopy(case)
            if field == "order":
                edited["schedule"][0].reverse()
            elif field == "digest":
                edited["engines"]["candidate"]["state_sha256"] = "wrong"
            elif field == "rate":
                edited["engines"]["candidate"]["samples"][0]["cpu_ns"] *= 2
            elif field == "gate":
                edited["engines"]["libvte"]["comparable"] = True
            else:
                edited["candidate_cpu_ratios"]["libvte"] = 1
            with self.subTest(field=field), self.assertRaises(ValueError):
                check(edited, report, b"X", False)

    def test_cursor_rejection_cannot_turn_into_a_speedup(self):
        rejected = subprocess.CalledProcessError(1, "gtk", stderr=b"cursor API and independent report disagree")
        result = self.exercise([output(), output(), rejected, output(), output()], peer=True)
        self.assertEqual(result["candidate_cpu_ratios"], {"baseline": 1})
        self.assertEqual(result["engines"]["libvte"]["samples"], [])
        failed = subprocess.CalledProcessError(1, "gtk", stderr=b"other adapter failure")
        with self.assertRaisesRegex(RuntimeError, "other adapter failure"):
            self.exercise([output(), output(), failed], peer=True)

    def test_match_history_uses_observed_depth_and_keeps_ghostty_budget(self):
        def fake(engine, depth):
            rows = "".join(f"R {i} \n" for i in range(40, 40 + depth))
            extra = "G 1\nS 0\n" if engine == "ghostty" else ""
            return output().replace(b" 0 120 40", f" {depth} 120 40".encode()) + (rows + extra).encode()

        def invoke(command, **kwargs):
            engine, _, _, budget, *_ = command
            if engine == "ghostty":
                self.assertIn(budget, ("550", "720"))
                return fake(engine, 2 if budget == "550" else 7)
            self.assertEqual(budget, "47" if engine == "libvte" else "7")
            return fake(engine, 8 if engine == "libvte" else 7)

        names = ("baseline", "candidate", "ghostty", "libvte")
        options = SimpleNamespace(mib=1, tracked=False, transcript=False, columns=120, rows=40, trials=2,
                                  match_history=True)
        with tempfile.TemporaryDirectory() as tmp, patch.object(subprocess, "check_output", side_effect=invoke):
            case = PANEL["measure"]("probe", b"X", 5, {n: n for n in names},
                                    options, Path(tmp) / "data")
        self.assertEqual(case["saved"], 7)
        self.assertEqual(case["calibration"]["argument"], 720)
        self.assertEqual(case["candidate_cpu_ratios"], {"baseline": 1, "ghostty": 1})
        self.assertIn("actual_depth", case["engines"]["libvte"]["differences"])


if __name__ == "__main__":
    unittest.main()
