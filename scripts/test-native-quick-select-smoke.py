#!/usr/bin/env python3
"""Test the Quick Select PTY fixture and evidence checks without a display."""
import importlib.util
import runpy
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import termios
import time
import unittest
from unittest import mock

script = Path(__file__).with_name("native-quick-select-smoke.py")
spec = importlib.util.spec_from_file_location("quick", script)
quick = importlib.util.module_from_spec(spec)
spec.loader.exec_module(quick)


class QuickSelectTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.out = Path(directory.name) / "run with spaces"
        self.env, self.work = quick.prepare(self.out)

    def test_desktop_contract_covers_every_dispatched_case(self):
        desktop = runpy.run_path(str(Path(__file__).with_name("native-desktop-smoke.py")))
        names = [case[0] for case in quick.CASES]
        self.assertEqual(names, desktop["QUICK_SELECT_CASES"])
        self.assertEqual(len(names), len(set(names)))
        self.assertGreaterEqual(len(quick.PROBES), len(names))
        self.assertEqual([case[0] for case in quick.HISTORY_CASES], desktop["HISTORY_CASES"])

    def test_completed_commands_only_emit_the_paths_in_the_disposable_shell(self):
        out = self.out / "block session with 'quotes'"
        env, work = quick.prepare(out, history=True)
        self.assertEqual(env["AETHER_STARTUP"], "block")
        self.assertEqual(env["SHELL"], "/bin/bash")
        self.assertEqual(Path(env["HOME"]).parent, out)
        self.assertEqual(Path(env["CANVAS_PROBE_READY"]), out / "shell-ready")
        for config in (".bashrc", ".bash_profile"):
            profile = Path(env["HOME"]) / config
            subprocess.run([env["SHELL"], "-n", profile], check=True)
            self.assertNotIn(quick.HISTORY_PATH, profile.read_text())
        outputs = []
        for name in ("quickone", "quicknext", "quickdone"):
            outputs.append(subprocess.check_output([name], cwd=work, env=env))
            self.assertTrue((out / (name + ".seen")).is_file())
        self.assertIn(quick.HISTORY_PATH.encode(), outputs[0])
        self.assertIn(b"./clipped/left\x1b[8m./notshown/hidden.rs:17\x1b[0m./clipped/right", outputs[0])
        self.assertGreaterEqual(outputs[1].count(b"\n"), 80)
        self.assertNotIn(b"reported", outputs[1] + outputs[2])
        self.assertFalse((out / "fixture-shell").exists())

    def test_history_checks_both_the_hidden_text_and_its_visible_fragments(self):
        queries = {name: (query, expected) for name, query, _, expected in quick.HISTORY_CASES}
        self.assertEqual(queries["history"], ("source:history type:path line:17 reported", quick.HISTORY_PATH))
        self.assertEqual(queries["not-grid"], ("source:grid reported", None))
        self.assertEqual(queries["concealed"], ("source:history notshown", None))
        self.assertEqual(queries["partial-line"], ("source:history clipped", None))

    def test_shell_paints_after_resize_then_updates_and_records_raw_input(self):
        master, slave = os.openpty()
        self.addCleanup(os.close, master)
        with os.fdopen(slave, "r+b", buffering=0) as tty:
            app = subprocess.Popen([self.env["SHELL"]], env=self.env, cwd=self.work,
                                   stdin=tty, stdout=tty)
        self.addCleanup(app.wait, 3)
        self.addCleanup(app.terminate)

        def read_until(target):
            deadline = time.monotonic() + 5
            data = bytearray()
            while target not in data and time.monotonic() < deadline:
                if select.select([master], [], [], .1)[0]:
                    data.extend(os.read(master, 4096))
            self.assertIn(target, data)
            return bytes(data)

        termios.tcsetwinsize(master, (38, 156))
        (self.out / "go").touch()
        start = read_until(b"48;2;67;233;143m")
        self.assertIn(b";149H", start)
        for value in (quick.SECOND, quick.ARTIFACT, quick.OLD, quick.WINDOWS,
                      quick.LOCATION, quick.RANGE_URL, quick.GREP + ":let",
                      "net/config.ini:16:" + quick.GREP_ADDRESS):
            self.assertIn(value.encode(), start)
        self.assertNotIn(quick.NEW.encode(), start)
        termios.tcsetwinsize(master, (38, 107))
        smaller = read_until(b"48;2;67;233;143m")
        self.assertIn(b";100H", smaller)
        self.assertIn(quick.OLD.encode(), smaller)
        self.assertNotIn(b"\x1b[?1049h", smaller)
        os.write(master, b"a\r\x1b")
        (self.out / "refresh").touch()
        update = read_until(b"48;2;232;113;28m")
        self.assertIn(quick.NEW.encode(), update)
        self.assertNotIn(b"a\r", update)
        self.assertNotIn(quick.LIVE.encode(), update)
        termios.tcsetwinsize(master, (40, 135))
        larger = read_until(b"48;2;232;113;28m")
        self.assertIn(b";128H", larger)
        self.assertIn(quick.NEW.encode(), larger)
        self.assertNotIn(quick.OLD.encode(), larger)
        (self.out / "manual-refresh").touch()
        latest = read_until(b"48;2;67;233;143m")
        self.assertIn(quick.LIVE.encode(), latest)
        self.assertNotIn(quick.NEW.encode(), latest)
        path = self.out / "received"
        quick.sidebar.wait_for(lambda: path.stat().st_size >= 3, "raw input", app, timeout=4)
        self.assertEqual(path.read_bytes(), b"a\r\x1b")

    def test_refresh_waits_for_the_dimmed_grid_and_keeps_the_query(self):
        desktop = mock.Mock(output=self.out, app=None)
        case = next(case for case in quick.CASES if case[0] == "manual-refresh")
        before, after = self.out / "before.png", self.out / "after.png"
        quick.sidebar.Image.new("RGB", (4, 4), (82, 43, 18)).save(before)
        quick.sidebar.Image.new("RGB", (4, 4), (26, 85, 58)).save(after)
        desktop.screenshot.side_effect = [before, before, after, after]
        clipboard = [quick.SENTINEL, quick.SENTINEL, quick.LIVE, quick.LIVE]
        with mock.patch.object(quick.sidebar, "write_clipboard"), mock.patch.object(quick.time, "sleep"), \
                mock.patch.object(quick.sidebar, "read_clipboard", side_effect=clipboard):
            quick.trial(desktop, *case, marker=(0, 0, 3, 3, 16))
        desktop.type.assert_called_once_with("type:path frozen", delay="28")
        self.assertEqual(desktop.key.call_args_list, [
            mock.call("ctrl+shift+space"), mock.call("F5"), mock.call("ctrl+Return")])
        self.assertTrue((self.out / "manual-refresh").is_file())
        self.assertEqual(desktop.screenshot.call_count, 4)

    def test_probe_rejects_a_key_that_leaked_into_the_terminal(self):
        received = self.out / "received"
        received.write_bytes(b"q\ra")
        desktop = mock.Mock(output=self.out, app=None)
        with self.assertRaisesRegex(RuntimeError, "Unexpected PTY input"):
            quick.probe(desktop, b"q", "a")

    def test_line_filters_expect_visible_locations_and_ignore_ports_and_queries(self):
        cases = {name: (query, key, expected) for name, query, key, expected in quick.CASES}
        self.assertEqual(cases["locations"],
                         ("line:42", "ctrl+Return", quick.WINDOWS + "\n" + quick.LOCATION))
        self.assertEqual(cases["grep"], ("type:path ext:rs line:25", "ctrl+Return", quick.GREP))
        self.assertEqual(cases["grep-address"], ("type:address 192.0", "Return", quick.GREP_ADDRESS))
        query, key, payload = cases["span-json"]
        self.assertEqual((query, key), ("ext:rs line:41-42", "shift+Return"))
        self.assertEqual(json.loads(payload), [quick.RANGE_URL, quick.LOCATION])
        self.assertEqual(cases["excluded"], ("line:40,42 -line:42", "Return", quick.RANGE_URL))
        self.assertEqual(cases["invalid-line"], ("type:path -line:42-", "Return", None))

    def test_explicit_ports_are_independent_of_location_and_url_query_numbers(self):
        cases = {name: (query, expected) for name, query, _, expected in quick.CASES}
        self.assertIn("view=42", quick.RANGE_URL)
        self.assertIn(":42:", quick.LOCATION)
        self.assertEqual(cases["explicit-port"], ("port:42", "127.0.0.1:42"))
        self.assertEqual(cases["service"],
                         ("scheme:wss host:*.example.test port:8400-8500", quick.ENDPOINT))
        self.assertEqual(cases["excluded-service"], ("port:8080,8443 -scheme:wss", quick.GREP_ADDRESS))
        self.assertEqual(cases["invalid-service"], ("-scheme:https,typo", None))

    def test_frames_exercise_copy_and_reject_incomplete_positions(self):
        cases = {name: (query, key, expected) for name, query, key, expected in quick.CASES}
        self.assertEqual(cases["trace-lines"], ("line:14", "ctrl+Return", quick.STACK + "\n" + quick.PYTHON))
        self.assertEqual(cases["rust-location"], ("ext:rs line:61 col:9", "Return", quick.RUST))
        self.assertEqual(cases["jvm-location"], ("ext:java line:91", "Return", quick.JVM))
        self.assertEqual(cases["quoted-location"], ("ext:cc line:23 col:2", "Return", quick.QUOTED))
        self.assertEqual(cases["invalid-column"], ("type:path -col:9-", "Return", None))
        self.assertEqual(cases["concealed-frame"], ("type:path line:97", "Return", None))

    def test_source_filter_restricts_results_to_the_alternate_screen(self):
        cases = {name: (query, key, expected) for name, query, key, expected in quick.CASES}
        self.assertEqual(cases["grid-only"], ("source:grid type:path line:42", "alt+2", quick.LOCATION))
        self.assertEqual(cases["no-history"], ("source:history", "Return", None))
        self.assertEqual(cases["invalid-source"], ("type:path -source:grid,typo", "Return", None))
        self.assertLessEqual(len(cases), len(quick.PROBES))
        self.assertEqual(len(set(quick.PROBES)), len(quick.PROBES))
        self.assertTrue(quick.PROBES.isascii() and quick.PROBES.isalnum())
        self.assertEqual(len(quick.CASES), len(cases))

    def test_explicit_file_actions_do_not_export_url_targets_or_lose_unicode(self):
        cases = {name: (key, expected) for name, _, key, expected in quick.CASES + quick.HISTORY_CASES}
        self.assertEqual(cases["bare-paths"], ("ctrl+shift+Return", "C:\\My Project\\Main.cpp\n./lib/parse.rs"))
        self.assertEqual(cases["file-names"], ("alt+n", "Main.cpp\nparse.rs"))
        self.assertEqual(cases["mixed-paths"], ("ctrl+shift+Return", "./lib/parse.rs"))
        self.assertEqual(cases["unicode-name"], ("alt+n", "错误 日志.rs"))
        self.assertEqual(cases["history-name"], ("alt+n", "源文件.rs"))
        self.assertEqual(cases["history-path"], ("ctrl+shift+Return", "./reported/源文件.rs"))
        self.assertEqual(cases["no-paths"], ("ctrl+shift+Return", None))

    def test_empty_filter_rejects_a_stale_bulk_copy(self):
        desktop = mock.Mock(output=self.out, app=None)
        with mock.patch.object(quick.sidebar, "write_clipboard"), mock.patch.object(quick.time, "sleep"), \
                mock.patch.object(quick.sidebar, "read_clipboard", side_effect=[quick.SENTINEL, quick.SENTINEL, "./bad"]):
            with self.assertRaisesRegex(RuntimeError, "changed the clipboard"):
                quick.trial(desktop, "empty", "real", "Return", None)

    def test_bulk_copy_preserves_order_and_has_no_trailing_newline(self):
        desktop = mock.Mock(output=self.out, app=None)
        stale = quick.FIRST + "\n" + quick.SECOND + "\n"
        with mock.patch.object(quick.sidebar, "write_clipboard"), mock.patch.object(quick.time, "sleep"), \
                mock.patch.object(quick.sidebar, "read_clipboard", side_effect=[quick.SENTINEL, stale, stale]):
            with self.assertRaisesRegex(RuntimeError, "filtered expected"):
                quick.trial(desktop, *quick.CASES[0])

    def test_multiple_types_keep_first_occurrences_in_screen_order(self):
        case = next(case for case in quick.CASES if case[0] == "mixed")
        expected = "\n".join([quick.URL, quick.FIRST, quick.SECOND])
        self.assertEqual(case, ("mixed", "type:url,path src .rs", "ctrl+Return", expected))
        desktop = mock.Mock(output=self.out, app=None)
        for bad in (quick.URL, quick.FIRST + "\n" + quick.SECOND, expected + "\n" + quick.FIRST,
                    quick.FIRST + "\n" + quick.SECOND + "\n" + quick.URL):
            with mock.patch.object(quick.sidebar, "write_clipboard"), mock.patch.object(quick.time, "sleep"), \
                    mock.patch.object(quick.sidebar, "read_clipboard", side_effect=[quick.SENTINEL, bad, bad]):
                with self.assertRaisesRegex(RuntimeError, "mixed expected"):
                    quick.trial(desktop, *case)

    def test_wayland_selection_uses_private_clipboard_and_preserves_real_bytes(self):
        desktop = mock.Mock(spec=quick.sidebar.WaylandWindow, app=None, output=self.out, env={})
        expected = quick.CASES[0][-1].encode()
        results = [mock.Mock(returncode=0, stdout=data) for data in
                   (b"", quick.SENTINEL.encode(), expected, expected)]
        with mock.patch.object(quick.subprocess, "run", side_effect=results) as command, \
                mock.patch.object(quick.time, "sleep"):
            quick.trial(desktop, *quick.CASES[0])
        actions = [call.args[0][0] for call in command.call_args_list]
        self.assertEqual(actions, ["wl-copy", "wl-paste", "wl-paste", "wl-paste"])
        self.assertEqual(command.call_args_list[0].kwargs["input"], quick.SENTINEL.encode())
        self.assertEqual(desktop.key.call_args_list, [mock.call("ctrl+shift+space"), mock.call("ctrl+Return")])


if __name__ == "__main__":
    unittest.main()
