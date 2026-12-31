#!/usr/bin/env python3
"""Check keyboard delivery, streaming output and raw PTY receipts without a display."""
import importlib.util
import io
import json
import os
from pathlib import Path
import select
import subprocess
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest import mock

import native_job_control as jobs

spec = importlib.util.spec_from_file_location("raw", Path(__file__).with_name("native-pty-burst-smoke.py"))
raw = importlib.util.module_from_spec(spec)
spec.loader.exec_module(raw)


class StreamingTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.out = Path(directory.name)

    def test_frost_renderer_is_explicit_in_private_child_only(self):
        for n, (app, choice, expected) in enumerate((
            ("frost", None, None),
            ("frost", "tiny-skia", "tiny-skia"),
            ("frost", "wgpu", "wgpu"),
            ("ember", "tiny-skia", None),
        )):
            args = SimpleNamespace(stream_lines=1024, rounds=1, job_control=False,
                                   workload="mixed", mode="block", backend="x11",
                                   ember_renderer="glow", frost_renderer=choice)
            with mock.patch.dict(os.environ, {"ICED_BACKEND": "inherited"}), \
                 mock.patch.object(raw.sidebar, "native_app", side_effect=InterruptedError) as launch:
                with self.assertRaises(InterruptedError):
                    raw.run(app, "unused", self.out / str(n), args)
                self.assertEqual(launch.call_args.args[3].get("ICED_BACKEND"), expected)
                self.assertEqual(os.environ["ICED_BACKEND"], "inherited")

    def test_stream_line_count_must_be_positive_before_launching_a_desktop(self):
        for value in ("0", "-1", "3,0", "7,-1,2"):
            argv = ["smoke", "--output", str(self.out), "--stream-lines", value, "bad"]
            with mock.patch.object(raw.sys, "argv", argv), \
                 mock.patch.object(raw.sys, "stderr", io.StringIO()) as errors:
                with self.assertRaises(SystemExit):
                    raw.main()
                self.assertIn("--stream-lines must be positive", errors.getvalue())

    def test_bad_stream_options_fail_before_launch(self):
        cases = [
            (["--stream-lines", "3,,7"], "--stream-lines expects"),
            (["--stream-lines", "3,7", "--rounds", "1"], "--rounds must match"),
            (["--stream-lines", "3", "--cadence-ms", "0"], "--cadence-ms must be positive"),
            (["--workload", "plain"], "require --stream-lines"),
            (["--job-control", "--stream-lines", "2"], "not allowed"),
            (["--job-control", "--cadence-ms", "1"], "require --stream-lines"),
            (["--cadence-ms", "25"], "require --stream-lines"),
            (["--async-capture"], "require --stream-lines"),
            (["--memory-capture", "--async-capture"], "--memory-capture requires X11"),
            (["--memory-capture", "--stream-lines", "3"], "--memory-capture requires X11"),
            (["--backend", "wayland", "--stream-lines", "3", "--async-capture", "--memory-capture"],
             "--memory-capture requires X11"),
            (["--disable-x11-repeat"], "requires an X11 stream test"),
            (["--backend", "wayland", "--stream-lines", "60", "--disable-x11-repeat"],
             "requires an X11 stream test"),
        ]
        for options, message in cases:
            argv = ["smoke", "--output", str(self.out), *options, "bad"]
            with self.subTest(options=options), mock.patch.object(raw.sys, "argv", argv), \
                 mock.patch.object(raw.sys, "stderr", io.StringIO()) as errors:
                with self.assertRaises(SystemExit):
                    raw.main()
                self.assertIn(message, errors.getvalue())

    def test_mixed_rounds_keep_exact_tails_and_equal_byte_controls(self):
        plain, wide = raw.stream_rows("plain"), raw.stream_rows("wide")
        for left, right in zip(plain, wide, strict=True):
            self.assertTrue(left.isascii())
            self.assertIn("👩🏽‍💻", right.decode())
            self.assertEqual(len(left), len(right))
        lines = raw.stream_lines("1,2,519")
        for number in range(1, 4):
            (self.out / f"stream-{number}.reset").touch()
            (self.out / f"stream-{number}.go").touch()
        data = bytearray()
        with mock.patch.object(raw, "write_all", data.extend):
            raw.stream_output(self.out, lines, 3, "mixed")
        expected = [plain[0], plain[0] + wide[0],
                    b"".join(plain + plain[:2] + wide + wide[:2] + plain + plain[:2] + wide + wide[:1])]
        self.assertEqual(data, raw.STREAM_READY.join(rows + raw.STREAM_END for rows in expected))
        for number, rows in enumerate(expected, 1):
            stats = json.loads((self.out / f"stream-{number}.json").read_text())
            self.assertEqual(stats["output_bytes"], len(rows) + len(raw.STREAM_END))
            self.assertEqual(len(stats["phase_started_ns"]), min(lines[number - 1], 4))
            self.assertEqual(stats["workload"], "mixed")

    def test_write_latency_pools_valid_keys_without_end_probes_or_post_write_keys(self):
        rows = [dict(write_started_ns=0, write_finished_ns=79, sent_ns=list(range(82)),
                     key_ms=list(reversed(range(80))) + [981]),
                dict(write_started_ns=1, write_finished_ns=21, sent_ns=list(range(22)),
                     key_ms=[982] + list(range(80, 100))),
                dict(write_started_ns=1, write_finished_ns=1, sent_ns=[1])]
        self.assertEqual(raw.write_key_ms(rows), dict(count=100, p50=49, p95=94, p99=98, max=99))
        self.assertEqual(raw.write_key_ms(rows[2:]),
                         dict(count=0, p50=None, p95=None, p99=None, max=None))

    def test_capture_latency_pools_keys_through_each_first_match(self):
        # V6 traces have capture_ns but no separate host observation timestamp.
        frame = dict(capture_ns=50, matched=True)
        row = dict(ok=True, write_started_ns=10, sent_ns=[10, 50, 51, 60],
                   key_ms=[5, 30, 999], frame_samples=[dict(capture_ns=20, matched=False), frame])
        # The last probe is excluded even when its dispatch ties the cutoff.
        tied = dict(row, sent_ns=[40, 50], key_ms=[20])
        failed = dict(row, ok=False)
        missing = dict(row, frame_samples=[])
        self.assertEqual(raw.capture_key_ms([row, tied, failed, missing]),
                         dict(count=3, p50=20, p95=30, p99=30, max=30))
        self.assertEqual(raw.capture_key_ms([failed, missing]),
                         dict(count=0, p50=None, p95=None, p99=None, max=None))

    def test_post_write_keys_partition_the_capture_window_by_dispatch(self):
        frame = dict(matched=True, capture_ns=40)
        row = dict(ok=True, write_started_ns=10, write_finished_ns=20,
                   sent_ns=[10, 20, 21, 40, 41, 60], key_ms=[7, 999, 3, 99, 888],
                   frame_samples=[frame, dict(matched=True, capture_ns=80)])
        # Receipt of the key dispatched at 20 may be much later than capture.
        self.assertEqual(raw.write_key_ms([row]), raw.quantiles_ms([7, 999]))
        self.assertEqual(raw.capture_key_ms([row], after_write=True), raw.quantiles_ms([3, 99]))
        self.assertEqual(raw.capture_key_ms([row]), raw.quantiles_ms([7, 999, 3, 99]))
        # The trailing verification key is excluded even on a tied timestamp.
        tied = dict(row, sent_ns=[40, 40], key_ms=[6, 1234])
        skipped = [dict(row, ok=False), dict(row, frame_samples=[]),
                   dict(row, write_finished_ns=40), {k: v for k, v in row.items()
                                                      if k != "write_finished_ns"}]
        self.assertEqual(raw.capture_key_ms(skipped, after_write=True), raw.quantiles_ms([]))
        pooled = raw.capture_key_ms([row, tied, *skipped], after_write=True)
        self.assertEqual(pooled, raw.quantiles_ms([3, 99, 6]))

    def test_integrated_output_starts_in_the_requested_mode_with_a_launchable_fixture(self):
        for mode in ("block", "chat", "unified"):
            out = self.out / mode
            env, _ = raw.prepare(out, 8192, integrated_mode=mode)
            self.assertEqual(env["AETHER_STARTUP"], mode)
            self.assertEqual(env["SHELL"], "/bin/bash")
            self.assertEqual(raw.shutil.which("fixture-shell", path=env["PATH"]), str(out / "fixture-shell"))
        env, _ = raw.prepare(self.out / "shell")
        self.assertNotIn("AETHER_STARTUP", env)
        self.assertEqual(Path(env["SHELL"]).name, "fixture-shell")

    def test_a_painted_shell_cannot_pass_as_a_block_or_chat_frame(self):
        path = self.out / "stream-1.png"
        image = raw.sidebar.Image.new("RGB", (1592, 45), (34, 45, 63))
        image.paste((69, 105, 207), (1280, 7, 1316, 32))
        image.save(path)
        raw.check_aether_mode(path, "vte")
        for mode in ("block", "chat", "unified"):
            with self.assertRaises(RuntimeError):
                raw.check_aether_mode(path, mode)
        image.paste((69, 105, 207), (1460, 7, 1492, 32))
        image.save(path)
        with self.assertRaises(RuntimeError):
            raw.check_aether_mode(path, "chat")

    def test_writer_handles_short_writes_and_bounds_the_largest_block(self):
        (self.out / "stream-1.go").touch()
        data = bytearray()

        def partial(fd, view):
            self.assertEqual(fd, 1)
            data.extend(view[:53])
            return min(len(view), 53)

        with mock.patch.object(raw.os, "write", partial):
            raw.stream_output(self.out, 129, 1)
        stats = json.loads((self.out / "stream-1.json").read_text())
        self.assertEqual(stats["output_bytes"], len(data))
        self.assertEqual(data.count(b"output load sample"), 129)
        self.assertEqual(data.count(raw.STREAM_END), 1)
        self.assertTrue(data.endswith(raw.STREAM_END))
        self.assertNotIn(b"?1049", data)
        sizes = []
        with mock.patch.object(raw.os, "write", lambda _, view: sizes.append(len(view)) or len(view)):
            raw.stream_output(self.out, 100_000, 1)
        self.assertLessEqual(max(sizes), 64 * 1024)
        self.assertGreater(sum(sizes), 10_000_000)

    def test_private_pty_accepts_keys_while_output_is_backpressured(self):
        out = self.out / "app"
        env, work = raw.prepare(out, 1025)
        master, slave = os.openpty()
        self.addCleanup(os.close, master)
        self.addCleanup(os.close, slave)
        with subprocess.Popen([env["SHELL"]], stdin=slave, stdout=slave, env=env, cwd=work) as child:
            try:
                (out / "go").touch()
                raw.sidebar.wait_for((out / "ready").exists, "PTY readiness", child, timeout=5)
                self.assertEqual(os.read(master, 4096), raw.STREAM_READY)
                (out / "stream-1.go").touch()
                raw.sidebar.wait_for((out / "stream-1.started").exists, "writer", child, timeout=5)
                os.write(master, b"abc")
                _, got, quiet = raw.read_until_quiet(out / "rx.jsonl", 0, 3, 5)
                self.assertTrue(quiet)
                self.assertEqual(got, b"abc")
                done = out / "stream-1.json"
                self.assertFalse(done.exists(), "writer must still be waiting for PTY capacity")
                data = bytearray()
                deadline = time.monotonic() + 5
                while not data.endswith(raw.STREAM_END):
                    self.assertTrue(select.select([master], [], [], max(0, deadline - time.monotonic()))[0])
                    data.extend(os.read(master, 65536))
                raw.sidebar.wait_for(done.exists, "stream stats", child, timeout=5)
                self.assertEqual(len(data), json.loads(done.read_text())["output_bytes"])
                self.assertEqual(data.count(b"output load sample"), 1025)
            finally:
                child.terminate()

    def stream(self, backend="x11", *, native=True, change=bytes, marker=True, early=False,
               cadence_ms=None, capture_ms=None, check_ms=0, observe_ms=0, memory_capture=False):
        path = self.out / "rx.jsonl"
        path.write_text('[0, "71"]\n')
        (self.out / "stream-2.started").touch()
        done = self.out / "stream-2.json"
        done.unlink(missing_ok=True)
        now = 0
        captured = None
        typed = bytearray()

        def sleep(seconds):
            nonlocal now
            now += round(seconds * 1e9)
            if now >= 350_000_000 and not done.exists():
                done.write_text(json.dumps(dict(write_started_ns=0, write_finished_ns=now)))

        def screenshot(name):
            image = raw.sidebar.Image.new("RGB", (110, 30), raw.sidebar.MARKS[0])
            if not name.endswith("ready"):
                # Scattered orange noise must not count as a solid painted bar.
                for x in range(0, 110, 3):
                    image.paste(raw.sidebar.MARKS[1], (x, 0, x + 1, 10))
                if marker and (now if captured is None else captured) >= 600_000_000:
                    image.paste((220, 109, 29), (10, 15, 65, 24))
            file = self.out / f"{name}.png"
            image.save(file)
            return file

        def inject(keys, hold):
            self.assertFalse(hold)
            code = ord(keys[0])
            typed.append(code)
            if keys == ["z"]:
                # Many keys can arrive together on a slow client.
                with path.open("a") as log:
                    arrival = 0 if early else now + 1_500_000_000
                    log.write(json.dumps([arrival, change(typed).hex()]) + "\n")
            return [now], [code], [code] if native else []

        board = SimpleNamespace(backend=backend, inject=inject)
        desktop = SimpleNamespace(app=SimpleNamespace(poll=lambda: None), screenshot=screenshot,
                                  window="42", env={"DISPLAY": ":103"}, command=mock.Mock())
        desktop.command.return_value.stdout = "WINDOW=42\nX=4\nY=7\nWIDTH=110\nHEIGHT=30\nSCREEN=0\n"
        marker_check = raw.stream_marker

        def check(image):
            matched = marker_check(image)
            if capture_ms is None and matched:
                sleep(check_ms / 1000)
            return matched

        def submit(func, *args):
            nonlocal captured
            started = now
            captured = started + capture_ms * 1_000_000
            checked = captured + check_ms * 1_000_000
            due = checked + observe_ms * 1_000_000
            def result():
                sleep(max(0, due - now) / 1e9)
                sample = func(*args)
                sample.update(start_ns=started, capture_ns=captured, checked_ns=checked)
                return sample
            return SimpleNamespace(done=lambda: now >= due, result=result)

        with (mock.patch.object(raw, "clock", lambda: now), mock.patch.object(raw.time, "sleep", sleep),
              mock.patch.object(raw, "stream_marker", check),
              mock.patch.object(raw, "ThreadPoolExecutor") as executor):
            executor.return_value.__enter__.return_value.submit.side_effect = submit
            row, end = raw.stream_trial(board, desktop, path, 8192, 2, 1, 2, cadence_ms=cadence_ms,
                                        async_capture=capture_ms is not None, memory_capture=memory_capture)
            if memory_capture:
                desktop.command.assert_called_once_with("xdotool", "getwindowgeometry", "--shell", "42")
            else:
                desktop.command.assert_not_called()
            if capture_ms is not None:
                executor.assert_called_once_with(max_workers=1)
                self.assertEqual(len(row["frame_samples"]),
                                 executor.return_value.__enter__.return_value.submit.call_count)
        self.assertTrue((self.out / "stream-2.reset").exists())
        self.assertEqual(end, 2)
        return row

    def test_repeat_control_checks_server_state_and_keeps_event_mismatches(self):
        desktop = mock.Mock()
        desktop.command.return_value.stdout = "  auto repeat:  off    key click percent: 0"
        raw.disable_stream_repeat(desktop)
        self.assertEqual(desktop.command.call_args_list,
                         [mock.call("xset", "r", "off"), mock.call("xset", "q")])
        desktop.command.return_value.stdout = "auto repeat: on"
        with self.assertRaisesRegex(RuntimeError, "auto-repeat"):
            raw.disable_stream_repeat(desktop)
        row = self.stream(native=False)
        self.assertFalse(row["ok"])
        self.assertEqual(row["x11_observed_codes"], [])
        self.assertEqual(len(row["x11_expected_codes"]), row["physical_presses"])

    def test_async_capture_preserves_typing_across_slow_frames(self):
        row = self.stream(cadence_ms=25, capture_ms=150)
        self.assertTrue(row["ok"])
        self.assertEqual([s["matched"] for s in row["frame_samples"]], [False, True])
        self.assertEqual(row["key_interval_ms"]["max"], 25)
        self.assertEqual(row["all_key_ms"]["count"], row["physical_presses"] - 1)
        self.assertGreater(row["all_key_ms"]["count"], row["keys_during_write"])
        self.assertLessEqual(row["sent_ns"][-2], row["visible_ns"])
        self.assertLessEqual(row["visible_ns"], row["sent_ns"][-1])

    def test_memory_capture_preserves_dispatch_and_saves_only_the_checked_window_after_quiet(self):
        options = dict(cadence_ms=25, capture_ms=150, check_ms=20, observe_ms=25)
        expected = self.stream(**options)
        self.assertFalse(expected["memory_capture"])
        path = self.out / "stream-2.png"
        path.unlink()
        # A solid marker outside the window must never trigger a match.
        root = raw.sidebar.Image.new("RGB", (140, 60), raw.sidebar.MARKS[1])
        root.paste(raw.sidebar.MARKS[0], (4, 7, 114, 37))
        final = root.copy()
        final.paste((220, 109, 29), (14, 22, 69, 31))
        drain = raw.read_until_quiet

        def finish(*args, **kwargs):
            result = drain(*args, **kwargs)
            self.assertTrue(result[1].endswith(b"z") and result[2])
            self.assertFalse(path.exists())
            return result

        with mock.patch("PIL.ImageGrab.grab", side_effect=[root, final.copy()]) as grab, \
             mock.patch.object(raw, "read_until_quiet", finish):
            row = self.stream(memory_capture=True, **options)
        self.assertEqual(grab.call_args_list, [mock.call(xdisplay=":103")] * 2)
        self.assertEqual(row, dict(expected, memory_capture=True))
        with raw.sidebar.Image.open(path) as saved:
            self.assertEqual((saved.mode, saved.size), ("RGB", (110, 30)))
            self.assertEqual(saved.tobytes(), final.crop((4, 7, 114, 37)).tobytes())

    def test_memory_capture_retains_failed_frames_without_promoting_a_late_match(self):
        path = self.out / "stream-2.png"
        for matched, native in [(False, True), (True, True), (True, False)]:
            color = raw.sidebar.MARKS[int(matched)]
            root = raw.sidebar.Image.new("RGB", (140, 60), color)
            with self.subTest(matched=matched, native=native), \
                 mock.patch("PIL.ImageGrab.grab", return_value=root):
                row = self.stream(memory_capture=True, capture_ms=1800 if native else 300,
                                  cadence_ms=25, native=native)
                self.assertFalse(row["ok"])
                self.assertEqual(row["capture_key_ms"]["count"], 0)
                self.assertEqual(raw.stream_marker(path), matched)
                if native:
                    self.assertIsNone(row["visible_ns"])
                path.unlink()

    def test_async_capture_counts_keys_while_the_worker_checks_and_dispatcher_waits(self):
        row = self.stream(cadence_ms=25, capture_ms=150, check_ms=55, observe_ms=75)
        self.assertTrue(row["ok"])
        capture = row["first_match_capture_ns"]
        checked = row["first_match_checked_ns"]
        observed = row["first_match_observed_ns"]
        self.assertEqual(checked - capture, 55_000_000)
        self.assertGreaterEqual(observed - checked, 75_000_000)
        self.assertEqual(row["visible_ns"], observed)
        self.assertTrue(all(f["start_ns"] <= f["capture_ns"] <= f["checked_ns"] <= f["observed_ns"]
                            for f in row["frame_samples"]))
        sent = row["sent_ns"][:-1]
        self.assertTrue(any(capture < t <= checked for t in sent))
        self.assertTrue(any(checked < t <= observed for t in sent))
        count = sum(t <= capture for t in sent)
        self.assertEqual(row["post_capture_keys"], len(sent) - count)
        self.assertEqual(row["capture_key_ms"], raw.quantiles_ms(row["key_ms"][:count]))
        self.assertEqual(row["all_key_ms"]["count"], len(sent))

    def test_matching_frame_keeps_each_modes_original_deadline(self):
        # Synchronous checks can finish past the deadline after a timely capture.
        sync = self.stream(check_ms=1500)
        self.assertTrue(sync["ok"])
        self.assertEqual(sync["first_match_capture_ns"], sync["visible_ns"])
        self.assertEqual(sync["first_match_checked_ns"], 2_100_000_000)
        self.assertEqual(sync["first_match_observed_ns"], 2_100_000_000)
        self.assertEqual(sync["post_capture_keys"], 0)
        self.assertEqual(sync["capture_key_ms"], sync["all_key_ms"])
        # A queued match observed too late still fails in asynchronous mode.
        late = self.stream(cadence_ms=25, capture_ms=300, check_ms=40, observe_ms=1500)
        self.assertFalse(late["ok"])
        self.assertIsNone(late["visible_ns"])
        self.assertLess(late["first_match_checked_ns"], 2_000_000_000)
        self.assertGreater(late["first_match_observed_ns"], 2_000_000_000)
        self.assertEqual(late["capture_key_ms"]["count"], 0)
        self.assertGreater(late["all_key_ms"]["count"], 0)

    def test_late_async_match_and_invalid_keys_do_not_pass(self):
        row = self.stream(cadence_ms=25, capture_ms=1800)
        self.assertTrue(row["frame_samples"][-1]["matched"])
        self.assertFalse(row["ok"])
        self.assertIsNone(row["visible_ns"])
        row = self.stream(cadence_ms=25, native=False, capture_ms=300)
        self.assertFalse(row["ok"])
        self.assertEqual(row["all_key_ms"]["count"], 0)
        self.assertIsNone(row["all_key_ms"]["p95"])
        self.assertEqual(row["capture_key_ms"]["count"], 0)
        missing = self.stream(marker=False)
        for field in ("first_match_capture_ns", "first_match_checked_ns",
                      "first_match_observed_ns", "post_capture_keys"):
            self.assertIsNone(missing[field])
        self.assertIsNone(missing["capture_key_ms"]["p95"])

    def test_custom_key_interval_and_during_write_samples(self):
        row = self.stream(cadence_ms=23)
        self.assertTrue(row["ok"])
        self.assertEqual(row["cadence_ms"], 23)
        self.assertEqual(row["sent_ns"][:4], [0, 23_000_000, 46_000_000, 69_000_000])
        self.assertEqual(row["write_key_ms"]["count"], row["keys_during_write"])
        self.assertEqual(row["write_key_ms"]["max"], row["key_ms"][0])
        self.assertEqual(self.stream(cadence_ms=23, native=False)["write_key_ms"]["count"], 0)

    def test_both_backends_accept_slow_keys_and_keep_timestamps(self):
        for backend, field in [("x11", "x11_presses"), ("wayland", "wayland_acks")]:
            row = self.stream(backend)
            self.assertTrue(row["ok"])
            self.assertEqual(row[field], row["received_bytes"])
            self.assertEqual(row["expected_hex"], row["actual_hex"])
            self.assertEqual(row["received_ns"], [2_100_000_000] * row["received_bytes"])
            self.assertEqual(row["write_ms"], 360)
            self.assertEqual(row["total_visible_ms"], 600)
            self.assertEqual(row["flush_to_visible_ms"], 240)
            self.assertEqual(row["keys_during_write"], 3)
            self.assertEqual(row["arrivals_during_write"], 0)
            self.assertEqual(len(row["key_ms"]), row["physical_presses"] - 1)
            self.assertGreater(min(row["key_ms"]), 1000)

    def test_missing_paint_native_mismatch_and_changed_bytes_fail(self):
        for problem in [dict(marker=False), dict(native=False), dict(early=True),
                        dict(change=lambda keys: keys[:-1]), dict(change=lambda keys: keys + b"z"),
                        dict(change=lambda keys: b"q" + keys[1:])]:
            with self.subTest(problem=problem):
                self.assertFalse(self.stream(**problem)["ok"])


class JobControlTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix="native job ")
        self.addCleanup(directory.cleanup)
        self.out = Path(directory.name) / "probe"

    def test_only_the_launch_wrapper_changes_ignored_and_blocked_signals(self):
        self.out.mkdir()
        original = jobs.state()
        wrapper = jobs.launcher(self.out, raw.sys.executable)
        command = "import json, native_job_control as jobs; print(json.dumps(jobs.state()))"
        with subprocess.Popen([wrapper, "-B", "-c", command], stdout=subprocess.PIPE,
                              cwd=Path(jobs.__file__).parent) as process:
            state = json.loads(process.communicate(timeout=5)[0])
            self.assertEqual(process.returncode, 0)
        self.assertEqual(state, json.loads((self.out / "job-launcher.json").read_text()))
        self.assertEqual(state, dict(pid=process.pid, ignored=["SIGINT", "SIGQUIT"],
                                    blocked=["SIGINT", "SIGQUIT"]))
        self.assertEqual(original, jobs.state())

    def test_parent_and_foreground_must_both_prove_their_signal_state(self):
        parent = dict(pid=5, ignored=["SIGINT", "SIGQUIT"], blocked=["SIGINT", "SIGQUIT"])
        child = dict(pid=7, ignored=[], blocked=[], foreground=True,
                     canonical=True, isig=True, intr="03")
        jobs.check_state(parent, child, 5)
        for change in (dict(pid=6), dict(ignored=[]), dict(blocked=[])):
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, "Launcher"):
                jobs.check_state(parent | change, child, 5)
        for change in (dict(pid=5), dict(ignored=["SIGQUIT"]), dict(blocked=["SIGINT"]),
                       dict(isig=False), dict(intr="1c"), dict(foreground=False), dict(canonical=False)):
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, "foreground PTY"):
                jobs.check_state(parent, child | change, 5)

    def test_controlling_pty_delivers_interrupt_twice_and_accepts_exact_input(self):
        env, work = raw.prepare(self.out, rounds=2, job_control=True)
        master, slave = os.openpty()
        self.addCleanup(os.close, master)
        self.addCleanup(os.close, slave)
        # Become a fresh foreground group without changing the test runner.
        setup = """
import fcntl, os, signal, termios
fcntl.ioctl(0, termios.TIOCSCTTY, 0)
signals = [signal.SIGINT, signal.SIGQUIT]
for number in signals:
    signal.signal(number, signal.SIG_DFL)
signal.pthread_sigmask(signal.SIG_UNBLOCK, signals)
shell = os.environ["SHELL"]
os.execv(shell, [shell])
"""
        desktop = SimpleNamespace(
            window=42, type=lambda text, delay: os.write(master, text.encode()),
            key=lambda key: os.write(master, {"Return": b"\r", "ctrl+c": b"\x03"}[key]),
            screenshot=mock.Mock())
        args = SimpleNamespace(timeout=5, rounds=2, backend="x11", mode="block")
        parent = SimpleNamespace(pid=os.getpid(), poll=lambda: None)
        jobs.record(self.out, "launcher",
                    dict(pid=parent.pid, ignored=["SIGINT", "SIGQUIT"], blocked=["SIGINT", "SIGQUIT"]))
        with subprocess.Popen([raw.sys.executable, "-c", setup], start_new_session=True,
                              stdin=slave, stdout=slave, env=env, cwd=work) as child:
            try:
                (self.out / "go").touch()
                raw.sidebar.wait_for((self.out / "ready").exists, "canonical PTY", child, timeout=5)
                report = jobs.exercise(self.out, desktop, parent, args, raw.sidebar.wait_for)
                self.assertEqual(report["foreground"]["pid"], child.pid)
                self.assertEqual(report["passed"], report["total"])
                self.assertEqual(report["passed"], 2)
                self.assertIsNone(child.poll())
                desktop.screenshot.assert_called_once_with("job-resumed")
            finally:
                child.kill()

    def test_changed_pid_returned_control_byte_or_dropped_text_fails(self):
        self.out.mkdir()
        jobs.record(self.out, "launcher", dict(pid=5, ignored=["SIGINT", "SIGQUIT"],
                                               blocked=["SIGINT", "SIGQUIT"]))
        jobs.record(self.out, "child", dict(pid=7, ignored=[], blocked=[], foreground=True,
                                            canonical=True, isig=True, intr="03"))
        jobs.record(self.out, "1-reading", dict(pid=7, data=b"preflight1\n".hex()))
        jobs.record(self.out, "1-resumed", dict(pid=7, data=b"resume\n".hex()))
        app = SimpleNamespace(pid=5, poll=lambda: None)
        for receipt in (dict(pid=7, data="03"), dict(pid=9, foreground=True),
                        dict(pid=7, foreground=False), dict(pid=7, foreground=True)):
            jobs.record(self.out, "1-interrupt", receipt)
            stage = "resumed" if receipt == dict(pid=7, foreground=True) else "interrupt"
            with self.subTest(receipt=receipt), self.assertRaisesRegex(RuntimeError, stage):
                jobs.exercise(self.out, mock.Mock(), app,
                              SimpleNamespace(rounds=1, timeout=1), raw.sidebar.wait_for)


class WaylandTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.path = Path(self.directory.name) / "rx.jsonl"
        self.node = dict(pid=7, id=50, shell="xdg_shell", focused=True)
        self.board = raw.WaylandKeys.__new__(raw.WaylandKeys)
        self.board.desktop = SimpleNamespace(window_node=lambda: self.node, window=50, app=SimpleNamespace(pid=7))

    def test_keymap_covers_every_burst_and_navigation_keeps_full_sequences(self):
        names = {key for _, keys in raw.cases() for key in keys}
        self.assertEqual(len({self.board.codes[k] for k in names}), len(names))
        cases = dict(raw.cases())
        self.assertEqual([len(cases[k]) for k in cases], [129, 112, 257, 514, 1])
        keyboard = self.board.device = SimpleNamespace(stdin=io.StringIO())
        keys = ["a", "1", "Left", "BackSpace", "Return"]
        expected = b"a1\x1b[D\x7f\r"
        self.path.write_text(json.dumps([0, "71"]) + "\n" + json.dumps([0, expected.hex()]) + "\n")
        with mock.patch.object(self.board, "ack") as ack:
            row, end = raw.trial(self.board, self.path, "navigation", keys, 1, 1, 1)
        self.assertTrue(row["ok"])
        self.assertEqual(end, 2)
        self.assertNotIn("x11_presses", row)
        self.assertEqual(row["wayland_acks"], len(keys))
        self.assertEqual(ack.call_count, 2 * len(keys))
        self.assertEqual(keyboard.stdin.getvalue(), "".join(
            f"{code} 1\n{code} 0\n" for code in [30, 2, 105, 14, 28]))

    def test_wrong_window_or_xwayland_never_receives_input(self):
        for mismatch in [dict(id=55), dict(shell="xwayland"), dict(focused=False), dict(pid=9)]:
            with mock.patch.dict(self.node, mismatch), mock.patch.object(self.board, "transition") as send:
                with self.assertRaises(RuntimeError):
                    self.board.inject(["q"], False)
                send.assert_not_called()

    def test_keyboard_must_acknowledge_each_transition(self):
        for response in ["", "error\n"]:
            self.board.device = SimpleNamespace(stdin=io.StringIO(), stdout=io.StringIO(response))
            with mock.patch.object(raw.select, "select", return_value=([self.board.device.stdout], [], [])):
                with self.assertRaisesRegex(RuntimeError, "keyboard missed"):
                    self.board.inject(["q"], False)

    def hold(self, before=b"hhh", tail=b"h", probe=b"z", quiet=True):
        self.path.write_text(json.dumps([0, "71"]) + "\n" + json.dumps([0, before.hex()]) + "\n")
        rows = [([(0, before), (0, tail)], before + tail, quiet), ([(0, probe)], probe, True)]
        with mock.patch.object(self.board, "transition") as send, mock.patch.object(raw.time, "sleep"), \
             mock.patch.object(raw, "read_until_quiet", side_effect=rows):
            row, end = raw.trial(self.board, self.path, "hold", ["h"], 1, 1, 1)
        self.assertEqual(send.call_args_list, [mock.call(35, True), mock.call(35, False),
                                               mock.call(44, True), mock.call(44, False)])
        self.assertEqual(end, 4)
        return row

    def test_hold_needs_real_pre_release_repeats_and_stops_before_next_key(self):
        row = self.hold()
        self.assertTrue(row["ok"])
        self.assertEqual(row["hold_repeats"], 2)
        self.assertTrue(row["hold_released"])
        self.assertNotIn("expected_bytes", row)
        for bad in [dict(before=b"h", tail=b"hh"), dict(tail=b"\r"), dict(quiet=False),
                    dict(probe=b"hz"), dict(probe=b"zh"), dict(probe=b"")]:
            self.assertFalse(self.hold(**bad)["ok"], bad)

    def test_release_needs_a_bounded_tail_even_if_the_probe_is_clean(self):
        # Keep real polling/offset logic. The clock and PTY reader share
        # monotonic timestamps, including a busy client draining late frames.
        for tail_ms, accepted in [(0, True), (375, True), (500, True), (525, False), (1000, False)]:
            now = 0
            packets = [(0, b"h"), (150_000_000, b"h"), (175_000_000, b"h")]

            def sleep(seconds):
                nonlocal now
                now += round(seconds * 1e9)

            def transition(code, pressed):
                if code == 35 and not pressed:
                    packets.extend((now + ms * 1_000_000, b"h") for ms in range(25, tail_ms + 1, 25))
                if code == 44 and pressed:
                    packets.append((now, b"z"))

            with self.subTest(tail_ms=tail_ms), mock.patch.object(raw, "clock", lambda: now), \
                 mock.patch.object(raw.time, "sleep", sleep), mock.patch.object(self.board, "transition", transition), \
                 mock.patch.object(raw, "receive", lambda _: [p for p in packets if p[0] <= now]):
                row, end = raw.trial(self.board, self.path, "hold", ["h"], 1, 0, 12)
                self.assertEqual(end, len(packets))
                self.assertEqual(row["hold_repeats"], 2)
                self.assertEqual(row["release_ack_ns"], 650_000_000)
                self.assertEqual(row["last_input_after_release_ns"], tail_ms * 1_000_000)
                self.assertEqual(row["after_release_hex"], b"z".hex())
                self.assertEqual(row["hold_released"], accepted)
                self.assertEqual(row["ok"], accepted)

    def test_quiet_before_keyup_cannot_count_as_post_release_quiet(self):
        held = [(0, b"hhh")]
        received = held + [(340_000_000, b"h")]
        with mock.patch.object(raw, "receive", side_effect=[held, received]), \
             mock.patch.object(raw, "clock", side_effect=[300_000_000, 310_000_000, 320_000_000, 525_000_000]), \
             mock.patch.object(raw.time, "sleep") as wait:
            chunks, got, quiet = raw.read_until_quiet(self.path, 0, 3, 1, since=300_000_000)
        self.assertTrue(quiet)
        self.assertEqual(chunks, received)
        self.assertEqual(got, b"hhhh")
        wait.assert_called_once()

    def test_leftover_input_fails_the_next_burst(self):
        self.path.write_text(json.dumps([0, "7a71"]) + "\n")
        with mock.patch.object(self.board, "transition"):
            row, _ = raw.trial(self.board, self.path, "type-128", ["q"], 1, 0, 1)
        self.assertFalse(row["ok"])

    def test_burst_waits_for_the_previous_group_without_discarding_its_bytes(self):
        # Two chunks of navigation sequences need three bytes per key.
        # A single substituted byte at a boundary must still fail the trial.
        expected = b"\x1b[D" * 48
        prior = [(0, b"q")]
        first = prior + [(0, expected[:-1] + b"A")]
        with mock.patch.object(self.board, "transition") as send, \
             mock.patch.object(raw, "receive", side_effect=[prior, first, first + [(0, b"x")]]), \
             mock.patch.object(raw.time, "sleep") as wait:
            row, end = raw.trial(self.board, self.path, "navigation", ["Left"] * 48 + ["x"], 1, 1, 1)
        wait.assert_called_once()
        self.assertEqual(send.call_count, 2 * 49)
        self.assertFalse(row["ok"])
        self.assertEqual(end, 3)
        self.assertEqual(row["expected_bytes"], row["received_bytes"])

    def test_drain_budget_allows_slow_dispatch_but_burst_stays_bounded(self):
        now = 0
        packets = []

        def sleep(seconds):
            nonlocal now
            now += round(seconds * 1e9)

        def transition(code, pressed):
            sleep(.010)
            if not pressed:
                packets.append((now + 1_000_000, b"a"))

        with mock.patch.object(raw, "clock", lambda: now), mock.patch.object(raw.time, "sleep", sleep), \
             mock.patch.object(self.board, "transition", transition), \
             mock.patch.object(raw, "receive", lambda _: [p for p in packets if p[0] <= now]):
            row, end = raw.trial(self.board, self.path, "test", ["a"] * 97, 1, 0, 1)
            self.assertTrue(row["ok"])
            self.assertEqual(end, 97)
            with self.assertRaisesRegex(TimeoutError, "dispatch timed out"):
                self.board.inject(["a"] * 128, False, path=self.path, offset=end, timeout=1)


if __name__ == "__main__":
    unittest.main()
