"""Exercise independent resource replay against a small controlled recording."""

from hashlib import sha256
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch


REPLAY = runpy.run_path(str(Path(__file__).with_name("e08-verify-native-resources.py")))


class NativeResourceReplayTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.read_recording = REPLAY["read_recording"]
        # These fixtures use marker placeholders. Live replay checks actual PNGs.
        mock = patch.dict(self.read_recording.__globals__, verify_color=lambda data, generation: None)
        mock.start()
        self.addCleanup(mock.stop)
        self.prepare_recording()

    def write(self, name, value):
        (self.root / name).write_text(json.dumps(value) + "\n")

    def prepare_recording(self):
        host = dict(pid=11, parent_pid=10, start_ticks="30", rss_bytes=20, pss_bytes=14)
        witness = dict(pid=12, parent_pid=11, start_ticks="31", rss_bytes=10, pss_bytes=8)
        helper = dict(pid=13, parent_pid=10, start_ticks="32", rss_bytes=15, pss_bytes=10)
        self.rows, phases, colors = [], [], []
        accepted = 0
        for generation, (phase, mode) in enumerate(REPLAY["PHASES"], 1):
            payload = 400 if mode == "flood" else 0
            timestamp = generation * 10_000_000_000

            def checkpoint(offset, count):
                return dict(requested_ns=timestamp + offset - 2, observed_ns=timestamp + offset,
                            generation=generation, mode=mode, accepted_output_bytes=count + 10,
                            accepted_payload_bytes=count)

            start = checkpoint(0, accepted)
            progress = checkpoint(1_000_000_000, accepted + payload // 2)
            end = checkpoint(2_000_000_000, accepted + payload)
            accepted += payload
            fields = dict(owned_scope_rss_bytes=45, owned_scope_pss_bytes=32, host_threads=2, host_fds=4)
            self.rows.append(dict(
                cycle=1, phase=phase, sample=0, observer_ns=progress["observed_ns"] + 1,
                observer_sampling_ns=1, witness_progress=progress,
                xdamage_notifications=2, xdamage_private_root_notifications=3,
                host=host, descendants_including_host=[host, witness],
                summed_rss_bytes=30, summed_pss_bytes=22, **fields,
                adopted_process_trees=[dict(host=helper, descendants_including_host=[helper],
                                            summed_rss_bytes=15, summed_pss_bytes=10,
                                            host_threads=1, host_fds=2)],
            ))
            phases.append(dict(
                cycle=1, phase=phase, samples=1, elapsed_ns=2_000_000_000,
                accepted_pty_bytes=payload, accepted_payload_bytes=payload,
                accepted_payload_bytes_per_second=payload / 2,
                witness_start=start, witness_end=end,
                xdamage_notifications=2, xdamage_private_root_notifications=3,
                resources={field: dict(first=n, last=n, peak=n, median=n) for field, n in fields.items()},
            ))
            if mode == "idle":
                name = f"cycle-01-{phase}.png"
                (self.root / name).write_bytes(b"synthetic marker fixture")
                colors.append(dict(generation=generation, phase=phase, color_verified=True,
                                   color_evidence=name))
        witness_id = dict(pid=12, identity=[11, "31"], clock_identity={"boot_id": "fixture"})
        adopted = dict(pid=13, parent_pid=10, start_ticks="32")
        self.report = dict(
            schema="jterm-gtk-resource-experiment/1", app="forge", status="passed",
            cycles=1, phase_seconds=2, phases=phases,
            xdamage_status="available", xdamage_positive_controls=colors,
            binary_sha256="a" * 64, source_revision="b" * 40, core_revision="c" * 40,
            host=dict(pid=11, start_ticks="30", executable_sha256="a" * 64),
            witness=witness_id, clock_identity=witness_id["clock_identity"],
            owned_child_subreaper=True, latest_frame_recovered=True, graceful_close_exit_code=0,
            owned_helpers_after_gui_exit=[adopted],
            fixture_helper_teardown=dict(
                remaining=[], forced=False,
                helpers=[dict(adopted, reaped=True, kill_sent=False, wait_status=15, exit_code=-15)],
            ),
            idle_recovery=[dict(cycle=1, initial_median_pss_bytes=32, restored_median_pss_bytes=32,
                                delta_pss_bytes=0, restored_observed_ns=42_000_000_000)],
        )
        self.write("report.json", self.report)
        self.write("witness.json", witness_id)
        self.write("witness-done.json", dict(status="passed", generation=5, accepted_output_bytes=815))
        self.write("ack.json", dict(mode="quit", generation=5, accepted_output_bytes=815))
        self.write_samples()

    def write_samples(self):
        (self.root / "samples.jsonl").write_text(
            "".join(json.dumps(row) + "\n" for row in self.rows))

    def seal(self):
        self.write("artifact-manifest.json", dict(
            schema="jterm-native-resource-artifacts/1",
            files_sha256={path.name: sha256(path.read_bytes()).hexdigest() for path in self.root.iterdir()},
        ))

    def test_replays_raw_census_timing_and_manifest(self):
        unsealed = self.read_recording(self.root)
        self.assertFalse(unsealed["recorded_manifest_verified"])
        self.assertEqual(unsealed["restored_idle_processes"][0]["processes"][0]["executable_basenames"], [])
        self.seal()
        result = self.read_recording(self.root)
        self.assertTrue(result["recorded_manifest_verified"])
        self.assertEqual(result["accepted_payload_bytes"], 800)
        self.assertEqual(result["peak_owned_pss_bytes"], 32)
        self.assertEqual(result["sampled_rows"], 4)
        self.assertEqual(result["artifact_sha256"], unsealed["artifact_sha256"])

    def test_attributes_restored_memory_to_sampled_process_births(self):
        restored = self.rows[-1]
        restored["host"]["executable_basename"] = "forge"
        restored["host"]["private_dirty_bytes"] = 7
        restored["adopted_process_trees"][0]["host"]["executable_basename"] = "observer-helper"
        self.write_samples()
        processes = self.read_recording(self.root)["restored_idle_processes"][0]["processes"]
        self.assertEqual(processes, [
            dict(pid=11, start_ticks="30", role="desktop", sampled_rows=1,
                 executable_basenames=["forge"], rss_median_bytes=20, pss_median_bytes=14,
                 private_dirty_median_bytes=7),
            dict(pid=12, start_ticks="31", role="pty_witness", sampled_rows=1,
                 executable_basenames=[], rss_median_bytes=10, pss_median_bytes=8),
            dict(pid=13, start_ticks="32", role="helper", sampled_rows=1,
                 executable_basenames=["observer-helper"], rss_median_bytes=15, pss_median_bytes=10),
        ])
        restored["host"]["executable_basename"] = "/private/forge"
        self.write_samples()
        with self.assertRaisesRegex(ValueError, "invalid process executable basename"):
            self.read_recording(self.root)

    def test_rejects_short_measured_final_idle_when_recording_declares_longer_hold(self):
        self.report["final_idle_seconds"] = 5
        self.write("report.json", self.report)
        with self.assertRaisesRegex(ValueError, "phase duration differs or is too short"):
            self.read_recording(self.root)

    def test_manifest_detects_changed_bytes_even_when_metrics_match(self):
        self.seal()
        report = self.root / "report.json"
        report.write_bytes(report.read_bytes() + b"\n")
        with self.assertRaisesRegex(ValueError, "digest differs"):
            self.read_recording(self.root)

    def test_current_recorders_require_their_recording_time_manifest(self):
        self.report.update(launch_helper_sha256="d" * 64, process_helper_sha256="e" * 64)
        self.write("report.json", self.report)
        with self.assertRaisesRegex(ValueError, "missing recording-time"):
            self.read_recording(self.root)
        self.seal()
        self.assertTrue(self.read_recording(self.root)["recorded_manifest_verified"])

    def test_rejects_incomplete_phase_and_wrong_owned_scope(self):
        original = self.rows[0]["owned_scope_pss_bytes"]
        self.rows[0]["owned_scope_pss_bytes"] = original + 1
        self.write_samples()
        with self.assertRaisesRegex(ValueError, "owned-scope RSS/PSS"):
            self.read_recording(self.root)
        self.rows[0]["owned_scope_pss_bytes"] = original
        self.rows.pop()
        self.write_samples()
        with self.assertRaisesRegex(ValueError, "raw sample sequence"):
            self.read_recording(self.root)

    def test_rejects_running_report_and_missing_owned_helper_reap(self):
        self.report["fixture_helper_teardown"]["helpers"] = []
        self.write("report.json", self.report)
        with self.assertRaisesRegex(ValueError, "owned helper cleanup"):
            self.read_recording(self.root)
        self.report["status"] = "running"
        self.write("report.json", self.report)
        with self.assertRaisesRegex(ValueError, "completed successful"):
            self.read_recording(self.root)


if __name__ == "__main__":
    unittest.main()
