#!/usr/bin/env python3
"""Pure receipt validation regressions; does not launch a terminal or X11."""
import ast
import ctypes
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
from types import SimpleNamespace

spec = importlib.util.spec_from_file_location(
    "parallel", Path(__file__).with_name("native-pty-parallel-smoke.py"))
parallel = importlib.util.module_from_spec(spec)
spec.loader.exec_module(parallel)

MS = 1_000_000
TARGET = 1_000 * MS


def rows(name="hold", offsets=(0, 1, 2, 3, 4), hold_ms=650):
    result = []
    for app, offset, display in zip(parallel.APPS, offsets, range(5)):
        first = TARGET + offset * MS
        row = dict(app=app, display=f":{203 + display}", case=name,
                   ready_ns=TARGET - parallel.LEAD_NS, target_ns=TARGET,
                   first_ns=first, last_ns=first, injected_ns=first + (hold_ms + 3) * MS,
                   ok=True, actual_hex="68")
        row["hold_dispatch"] = dict(down_flushed_ns=first + MS,
                                    up_started_ns=first + (1 + hold_ms) * MS,
                                    up_flushed_ns=first + (2 + hold_ms) * MS) if name == "hold" else None
        result.append(row)
    return result


def streams(number=1, offsets=(0, 1, 2, 3, 4), duration=500):
    data = rows("stream", offsets=offsets)
    for row in data:
        start = row.pop("first_ns")
        shift = (number - 1) * 2_000 * MS
        row["ready_ns"] += shift
        row["target_ns"] += shift
        start += shift
        end = start + duration * MS
        row.update(round=number, stream_lines=8192, write_started_ns=start, write_finished_ns=end,
                   sent_ns=[start + 8 * MS, end + 100 * MS], received_ns=[start + 10 * MS, end + 101 * MS],
                   visible_ns=end + 90 * MS, actual_hex="617a", expected_hex="617a")
    return data


class StreamTimingTests(unittest.TestCase):
    def test_changing_sizes_share_one_schedule_and_retain_the_legacy_cli(self):
        args = SimpleNamespace(stream_lines=[100, 800, 200], rounds=None, workload="mixed",
                               cadence_ms=25, require_live_input=True)
        parser = SimpleNamespace(error=lambda message: self.fail(message))
        parallel.stream_plan(args, parser)
        self.assertEqual(args.rounds, 3)
        self.assertEqual(parallel.stream_options(args.stream_lines, args.workload, args.cadence_ms),
                         ["--stream-lines", "100,800,200", "--timeout", "90",
                          "--workload", "mixed", "--cadence-ms", "25"])
        self.assertEqual(parallel.stream_options(42, None, None),
                         ["--stream-lines", "42", "--timeout", "90"])
        for bad in [dict(rounds=2), dict(cadence_ms=0), dict(stream_lines=None, rounds=1)]:
            trial = SimpleNamespace(**(vars(args) | bad))
            with self.subTest(bad=bad), self.assertRaises(AssertionError):
                parallel.stream_plan(trial, parser)

    def test_latency_includes_keys_that_arrive_after_the_last_shared_write(self):
        data = streams()
        data[-1]["received_ns"][0] += 500 * MS
        samples = {app: [] for app in parallel.APPS}
        report = parallel.assess_stream(data, require_live_input=True, samples=samples)
        self.assertFalse(report["timing_proven"])
        self.assertEqual(report["deliveries_during_overlap"]["aether"], 0)
        self.assertEqual(samples["aether"], [502 * MS])
        self.assertEqual(report["shared_write_key_ms"]["aether"],
                         dict(count=1, p50=502, p95=502, p99=502, max=502))
        self.assertEqual(report["shared_write_key_ms"]["anvil"]["count"], 1)
        self.assertIsNone(parallel.latency_ms([])["p95"])
        self.assertEqual(parallel.latency_ms([i * MS for i in range(100, 0, -1)]),
                         dict(count=100, p50=50, p95=95, p99=99, max=100))

    def test_participants_cannot_mix_workloads_or_cadences(self):
        for key, value in [("workload", "wide"), ("cadence_ms", 50)]:
            data = streams()
            data[-1][key] = value
            with self.subTest(key=key), self.assertRaisesRegex(RuntimeError, "workload or cadence"):
                parallel.assess_stream(data)

    def test_writer_and_reader_verify_each_round_of_mixed_output(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for before, after in zip(streams(1), streams(2)):
                app = before.pop("app")
                after.pop("app")
                work = root / app / app
                work.mkdir(parents=True)
                info = dict(total=2, passed=2, stream_lines=[8192, 2], mode="block", workload="mixed", cadence_ms=25)
                (work.parent / "summary.json").write_text(json.dumps({app: info}))
                after["stream_lines"] = 2
                for row in (before, after):
                    start = row["write_started_ns"]
                    phases = [start + i * MS for i in range(min(4, row["stream_lines"]))]
                    receipt = dict(workload="mixed", phase_started_ns=phases, output_bytes=130 * row["stream_lines"],
                                   write_started_ns=start, write_finished_ns=row["write_finished_ns"])
                    row.update(receipt, cadence_ms=25)
                    (work / f"stream-{row['round']}.json").write_text(json.dumps(receipt))
                (work / "trials.jsonl").write_text(json.dumps(before) + "\n" + json.dumps(after) + "\n")
                chunks = [[1, "71"]] + [[t, b] for row in (before, after)
                                         for t, b in zip(row["received_ns"], ("61", "7a"))]
                (work / "rx.jsonl").write_text("".join(json.dumps(r) + "\n" for r in chunks))
            config = dict(workload="mixed", cadence_ms=25, require_live_input=True)
            self.assertTrue(parallel.collect(root, [8192, 2], 2, **config))
            summary = json.loads((root / "pty-parallel.json").read_text())
            self.assertEqual(summary["forge"]["shared_write_key_ms"]["count"], 2)
            with self.assertRaisesRegex(RuntimeError, "workload or cadence"):
                parallel.collect(root, [8192, 2], 2, workload="wide", cadence_ms=25)
            with self.assertRaisesRegex(RuntimeError, "round or line count"):
                parallel.collect(root, [8192, 8192], 2, **config)
            path = work / "stream-2.json"
            receipt["phase_started_ns"].reverse()
            path.write_text(json.dumps(receipt))
            with self.assertRaisesRegex(RuntimeError, "writer record"):
                parallel.collect(root, [8192, 2], 2, **config)
            (work / "trials.jsonl").write_text(json.dumps(before) + "\n" + json.dumps(after) + "\n")
            with self.assertRaisesRegex(RuntimeError, "stream phases"):
                parallel.collect(root, [8192, 2], 2, **config)

    def test_all_writers_and_first_probes_overlap(self):
        report = parallel.assess_stream(streams())
        self.assertTrue(report["timing_proven"])
        self.assertEqual(report["write_overlap_ns"], 496 * MS)
        self.assertEqual(report["write_start_spread_ns"], 4 * MS)
        self.assertEqual(set(report["dispatches_during_overlap"].values()), {1})

    def test_late_serial_or_unobserved_streams_cannot_claim_concurrency(self):
        for offsets, duration in [((0, 10, 20, 30, 40), 40), ((0, 1, 2, 3, 151), 500)]:
            self.assertFalse(parallel.assess_stream(streams(offsets=offsets, duration=duration))["timing_proven"])
        data = streams()
        data[0]["sent_ns"][0] += 500 * MS
        data[0]["received_ns"][0] += 500 * MS
        self.assertFalse(parallel.assess_stream(data)["timing_proven"])
        data = streams()
        data[1]["visible_ns"] = None
        self.assertFalse(parallel.assess_stream(data)["timing_proven"])

    def test_dispatch_and_arrival_are_measured_separately(self):
        data = streams()
        data[0]["received_ns"][0] += 500 * MS
        report = parallel.assess_stream(data)
        self.assertTrue(report["timing_proven"])
        self.assertFalse(report["all_readers_received_during_overlap"])
        self.assertEqual(report["arrivals_during_overlap"]["anvil"], 0)

    def test_live_input_pairs_each_key_with_its_own_arrival(self):
        data = streams()
        self.assertTrue(parallel.assess_stream(data, require_live_input=True)["timing_proven"])
        first = data[0]
        # a sent before all writers started, b received after one stopped.
        first.update(sent_ns=[TARGET + MS, TARGET + 50 * MS, TARGET + 600 * MS],
                     received_ns=[TARGET + 6 * MS, TARGET + 501 * MS, TARGET + 601 * MS],
                     expected_hex="61627a", actual_hex="61627a")
        report = parallel.assess_stream(data, require_live_input=True)
        self.assertTrue(report["all_readers_received_during_overlap"])
        self.assertEqual(report["dispatches_during_overlap"]["anvil"], 1)
        self.assertEqual(report["deliveries_during_overlap"]["anvil"], 0)
        self.assertFalse(report["timing_proven"])
        self.assertTrue(parallel.assess_stream(data)["timing_proven"])

    def test_missing_post_paint_probe_or_unexpected_pattern_is_rejected(self):
        for probes in ("6162", "627a", "717a", "7a", ""):
            data = streams()
            data[0].update(expected_hex=probes, actual_hex=probes)
            with self.subTest(probes=probes), self.assertRaises(RuntimeError):
                parallel.assess_stream(data)

    def test_crossed_displays_rounds_or_timestamps_are_rejected(self):
        for key, value in (("display", ":203"), ("round", 2), ("stream_lines", 10),
                           ("target_ns", TARGET - 1), ("write_started_ns", TARGET - 1),
                           ("write_finished_ns", TARGET - 1), ("visible_ns", TARGET)):
            data = streams()
            data[-1][key] = value
            with self.subTest(key=key), self.assertRaises(RuntimeError):
                parallel.assess_stream(data)

    def test_two_rounds_require_all_expected_bytes_and_one_receipt_per_round(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for before, after in zip(streams(1), streams(2)):
                app = before.pop("app")
                self.assertEqual(app, after.pop("app"))
                work = root / app / app
                work.mkdir(parents=True)
                info = dict(total=2, passed=2, stream_lines=8192, mode="block")
                (work.parent / "summary.json").write_text(json.dumps({app: info}))
                (work / "trials.jsonl").write_text(json.dumps(before) + "\n" + json.dumps(after) + "\n")
                chunks = [[1, "71"]] + [[t, b] for row in (before, after)
                                         for t, b in zip(row["received_ns"], ("61", "7a"))]
                (work / "rx.jsonl").write_text("".join(json.dumps(r) + "\n" for r in chunks))
            self.assertTrue(parallel.collect(root, 8192, 2))
            receipts = json.loads((root / "pty-parallel-timing.json").read_text())
            self.assertEqual([r["round"] for r in receipts], [1, 2])
            with self.assertRaises(RuntimeError):
                parallel.collect(root, 4096, 2)
            after["received_ns"][0] += 1
            (work / "trials.jsonl").write_text(json.dumps(before) + "\n" + json.dumps(after) + "\n")
            with self.assertRaisesRegex(RuntimeError, "input times"):
                parallel.collect(root, 8192, 2)
            (work / "trials.jsonl").write_text(json.dumps(before) + "\n" + json.dumps(before) + "\n")
            with self.assertRaises(RuntimeError):
                parallel.collect(root, 8192, 2)


class TimingTests(unittest.TestCase):
    def test_overlap(self):
        result = parallel.assess_timing(rows(), "hold")
        self.assertTrue(result["timing_proven"])
        self.assertEqual(result["hold_overlap_ns"], 646 * MS)

    def test_serialized_bytes_are_not_parallel(self):
        result = parallel.assess_timing(rows(offsets=(0, 700, 1400, 2100, 2800)), "hold")
        self.assertFalse(result["timing_proven"])
        self.assertLess(result["hold_overlap_ns"], 0)

    def test_late_even_with_overlap(self):
        result = parallel.assess_timing(rows(offsets=(151, 152, 153, 154, 155)), "hold")
        self.assertTrue(result["hold_overlap_proven"])
        self.assertFalse(result["timing_proven"])

    def test_short_hold(self):
        self.assertFalse(parallel.assess_timing(rows(hold_ms=649), "hold")["timing_proven"])

    def test_flush_delay_leaves_no_overlap(self):
        data = rows()
        last = data[-1]
        last["injected_ns"] += 800 * MS
        for key in last["hold_dispatch"]:
            last["hold_dispatch"][key] += 800 * MS
        result = parallel.assess_timing(data, "hold")
        self.assertTrue(result["common_start_proven"])
        self.assertFalse(result["hold_overlap_proven"])

    def test_missing_hold_is_inconclusive(self):
        data = rows()
        data[-1].pop("hold_dispatch")
        self.assertFalse(parallel.assess_timing(data, "hold")["timing_proven"])

    def test_short_case_only_common_start(self):
        result = parallel.assess_timing(rows("type-128"), "type-128")
        self.assertTrue(result["timing_proven"])
        self.assertNotIn("hold_overlap_proven", result)

    def test_threshold_inclusive(self):
        self.assertTrue(parallel.assess_timing(rows("type-128", offsets=(0, 1, 2, 3, 150)), "type-128")["timing_proven"])
        self.assertFalse(parallel.assess_timing(rows("type-128", offsets=(0, 1, 2, 3, 151)), "type-128")["timing_proven"])

    def test_invalid_receipts(self):
        for key, value in [("display", ":203"), ("target_ns", TARGET + MS),
                           ("first_ns", TARGET - MS), ("ready_ns", TARGET),
                           ("injected_ns", TARGET - MS), ("app", parallel.APPS[0])]:
            with self.subTest(key=key):
                data = rows()
                data[-1][key] = value
                with self.assertRaises(RuntimeError):
                    parallel.assess_timing(data, "hold")
        data = rows()
        data[-1]["hold_dispatch"]["up_flushed_ns"] = TARGET - MS
        with self.assertRaises(RuntimeError):
            parallel.assess_timing(data, "hold")


class CollectorTests(unittest.TestCase):
    def make_receipts(self, root, hold_offsets):
        fixture = {app: [] for app in parallel.APPS}
        for name in ("type-128", "navigation", "repeat-taps", "type-513", "hold"):
            for r in rows(name, hold_offsets if name == "hold" else (0, 1, 2, 3, 4)):
                fixture[r["app"]].append({k: v for k, v in r.items() if k != "app"})
        for app, trials in fixture.items():
            path = root / app
            work = path / app
            work.mkdir(parents=True)
            (path / "summary.json").write_text(json.dumps({app: dict(total=5, passed=5)}))
            (work / "trials.jsonl").write_text("".join(json.dumps(r) + "\n" for r in trials))
            (work / "rx.jsonl").write_text(json.dumps([1, "71" + "68" * 5]) + "\n")

    def test_accepted_receipts(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.make_receipts(root, (0, 1, 2, 3, 4))
            self.assertTrue(parallel.collect(root))
            self.assertEqual(len(json.loads((root / "pty-parallel-timing.json").read_text())), 5)

    def test_failed_overlap_keeps_byte_receipts(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.make_receipts(root, (0, 700, 1400, 2100, 2800))
            self.assertFalse(parallel.collect(root))
            timing = json.loads((root / "pty-parallel-timing.json").read_text())
            self.assertFalse(timing[-1]["timing_proven"])
            self.assertEqual(len((root / "pty-parallel.jsonl").read_text().splitlines()), 25)
            self.assertTrue(all(x["status"] == "pass" for x in json.loads((root / "pty-parallel.json").read_text()).values()))

    def test_missing_hold_cannot_pass_as_another_case(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.make_receipts(root, (0, 1, 2, 3, 4))
            for app in parallel.APPS:
                path = root / app / app / "trials.jsonl"
                trials = [json.loads(line) for line in path.read_text().splitlines()]
                trials[-1]["case"] = "other"
                path.write_text("".join(json.dumps(r) + "\n" for r in trials))
            with self.assertRaisesRegex(RuntimeError, "Incomplete trial set"):
                parallel.collect(root)

    def test_unaccounted_bytes_still_fail(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.make_receipts(root, (0, 1, 2, 3, 4))
            with (root / "anvil" / "anvil" / "rx.jsonl").open("a") as stream:
                stream.write(json.dumps([2, "68"]) + "\n")
            with self.assertRaisesRegex(RuntimeError, "Unaccounted input bytes"):
                parallel.collect(root)


class WaylandReceiptTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def receipts(self, index=0, stream=False):
        app = parallel.APPS[index]
        data = self.root / app
        work = data / app
        work.mkdir(parents=True)
        display = f"/private/seat-{index}/wayland-1"
        surface = dict(pid=200 + index, id=5, window=None, shell="xdg_shell")
        session = dict(backend="wayland", compositor="sway", xwayland=False, display=display,
                       output="HEADLESS-1", scale=1)
        (data / "wayland-session.json").write_text(json.dumps(session))
        (work / "wayland-surface.json").write_text(json.dumps(surface))
        (data / "sway.conf").write_text("xwayland disable\n")
        info = dict(backend="wayland", pid=surface["pid"], window=surface["id"])
        trials = []
        if stream:
            row = streams()[index]
            row.update(physical_presses=2, wayland_acks=2, native_ok=True)
            trials.append(row)
        else:
            fixed, _ = parallel.wayland_cases()
            for name, (presses, payload) in fixed.items():
                row = rows(name)[index]
                row.update(physical_presses=presses, wayland_acks=presses, expected_hex=payload.hex(),
                           actual_hex=payload.hex(), expected_bytes=len(payload), received_bytes=len(payload))
                trials.append(row)
            hold = rows()[index]
            hold.update(physical_presses=1, wayland_acks=1, before_release_hex="686868",
                        actual_hex="68686868", after_release_hex="7a", hold_repeats=2,
                        hold_released=True, release_ack_ns=hold["hold_dispatch"]["up_flushed_ns"],
                        last_input_after_release_ns=MS)
            trials.append(hold)
            info.update(hold_repeats=2, hold_released=True)
        for row in trials:
            row.pop("app")
            row["display"] = display
        info.update(total=len(trials), passed=len(trials))
        (data / "summary.json").write_text(json.dumps({app: info}))
        (work / "trials.jsonl").write_text("".join(json.dumps(r) + "\n" for r in trials))
        raw = "71" + "".join(r["actual_hex"] + r.get("after_release_hex", "") for r in trials)
        (work / "rx.jsonl").write_text(json.dumps([1, raw]) + "\n")
        return data, app, "wayland", info, trials

    def test_native_five_seat_receipts_include_the_independent_release_probe(self):
        for i in range(5):
            self.receipts(i)
        self.assertTrue(parallel.collect(self.root, backend="wayland"))
        report = json.loads((self.root / "pty-parallel-timing.json").read_text())
        self.assertEqual([r["backend"] for r in report], ["wayland"] * 5)
        raw = self.root / "anvil/anvil/rx.jsonl"
        stamp, data = json.loads(raw.read_text())
        self.assertTrue(data.endswith("7a"))
        raw.write_text(json.dumps([stamp, data[:-2]]) + "\n")
        with self.assertRaisesRegex(RuntimeError, "Unaccounted input"):
            parallel.collect(self.root, backend="wayland")

    def test_backend_surface_and_socket_are_bound_to_the_same_worker(self):
        data, app, backend, info, trials = receipt = self.receipts()
        with self.assertRaisesRegex(RuntimeError, "backend"):
            parallel.check_display(data, app, "x11", info, trials)
        with self.assertRaisesRegex(ValueError, "surface"):
            parallel.check_display(data, app, backend, dict(info, pid=9999), trials)
        with self.assertRaisesRegex(RuntimeError, "private Wayland display"):
            parallel.check_display(data, app, backend, info,
                                   [dict(row, display="/other/wayland-1") for row in trials])
        (data / "sway.conf").write_text("xwayland enable\n")
        with self.assertRaisesRegex(RuntimeError, "native Wayland seat"):
            parallel.check_display(*receipt)

    def test_shortened_fixed_payloads_and_wrong_key_counts_are_rejected(self):
        data, app, backend, info, trials = self.receipts()
        first = trials[0]
        for change in (dict(physical_presses=1, wayland_acks=1),
                       dict(wayland_acks=128), dict(x11_presses=129),
                       dict(actual_hex="61", expected_hex="61", expected_bytes=1, received_bytes=1)):
            with self.subTest(change=change), self.assertRaises(RuntimeError):
                parallel.check_display(data, app, backend, info, [dict(first, **change)])

    def test_incomplete_repeats_and_late_release_are_rejected(self):
        data, app, backend, info, trials = self.receipts()
        for change in (dict(hold_repeats=1), dict(actual_hex="68687868"),
                       dict(before_release_hex="6868"), dict(last_input_after_release_ns=600 * MS),
                       dict(hold_released=False), dict(after_release_hex="687a"),
                       dict(release_ack_ns=0), dict(physical_presses=True)):
            with self.subTest(change=change), self.assertRaises(RuntimeError):
                parallel.check_display(data, app, backend, info, [dict(trials[-1], **change)])

    def test_stream_requires_native_acknowledgements_for_every_probe(self):
        data, app, backend, info, trials = self.receipts(stream=True)
        parallel.check_display(data, app, backend, info, trials)
        for change in (dict(native_ok=False), dict(physical_presses=1, wayland_acks=1)):
            with self.subTest(change=change), self.assertRaisesRegex(RuntimeError, "Wayland stream"):
                parallel.check_display(data, app, backend, info, [dict(trials[0], **change)])


class InjectionBoundaryTests(unittest.TestCase):
    def test_inject_records_dispatch_boundaries_and_resets_between_cases(self):
        # Exercise the exact method with a fake X client and monotonic clock;
        # no native key events or real sleep.
        tree = ast.parse(Path(__file__).with_name("native-pty-burst-smoke.py").read_text())
        native = next(n for n in tree.body if isinstance(n, ast.ClassDef) and n.name == "NativeKeys")
        method = next(n for n in native.body if isinstance(n, ast.FunctionDef) and n.name == "inject")
        elapsed = 0
        events = []

        def clock():
            nonlocal elapsed
            elapsed += MS
            return elapsed

        def sleep(seconds):
            nonlocal elapsed
            self.assertEqual(seconds, .65)
            events.append("sleep")
            elapsed += 650 * MS

        env = dict(c=ctypes, clock=clock, time=SimpleNamespace(sleep=sleep))
        exec(compile(ast.Module(body=[method], type_ignores=[]), "<inject>", "exec"), env)
        board = SimpleNamespace(focused=lambda: 7, focus=7, keycode=lambda _: 42, display=1,
                                x=SimpleNamespace(XFlush=lambda *_: events.append("flush"),
                                                  XSync=lambda *_: events.append("sync"),
                                                  XCheckTypedEvent=lambda *_: 0),
                                xt=SimpleNamespace(XTestFakeKeyEvent=lambda _, code, pressed, delay:
                                                   events.append((code, pressed)) or True))
        stamps, codes, _ = env["inject"](board, ["h"], True)
        self.assertEqual(codes, [42])
        self.assertEqual(events, [(42, 1), "flush", "sleep", (42, 0), "flush", "sync"])
        h = board.hold_dispatch
        self.assertLess(stamps[0], h["down_flushed_ns"])
        self.assertGreaterEqual(h["up_started_ns"] - h["down_flushed_ns"], 650 * MS)
        self.assertGreater(h["up_flushed_ns"], h["up_started_ns"])
        env["inject"](board, ["q"], False)
        self.assertIsNone(board.hold_dispatch)


if __name__ == "__main__":
    unittest.main()
