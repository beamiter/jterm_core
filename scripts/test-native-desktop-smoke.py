#!/usr/bin/env python3
"""Offline checks for the desktop suite's result aggregation."""
import argparse
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("desktop", Path(__file__).with_name("native-desktop-smoke.py"))
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)


class DesktopSuite(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.root = Path(root.name)
        self.binary = self.root / "test app"
        self.binary.write_bytes(b"version 1")
        self.digest = desktop.sha256(self.binary)
        self.args = argparse.Namespace(output=self.root / "out", codex=None, jvide_root=None,
                                       backend="x11", terminal_ime=False, pointer_client=None,
                                       extended_quick_select=False, job_control=False, ember_renderer="wgpu")
        self.quick = dict(binary_sha256=self.digest, pty_bytes=37,
                          passed=desktop.QUICK_SELECT_CASES.copy())

    def report(self, data, case="typing", digest=None):
        file = "result.json" if case == "jvide" else "summary.json"
        (self.root / file).write_text(json.dumps(data))
        desktop.check_report(self.root, case, "forge", digest or self.digest)

    def test_partial_or_mismatched_results_are_failures(self):
        row = dict(binary_sha256=self.digest, passed=5, total=5, received_bytes=130, expected_bytes=130)
        self.report({"forge": row})
        for change in (dict(passed=4), dict(passed=1, total=1), dict(expected_bytes=0, received_bytes=0),
                       dict(received_bytes=131), dict(binary_sha256="other")):
            with self.assertRaises(ValueError):
                self.report({"forge": {**row, **change}})

    def test_wayland_rejects_x11_foreign_surfaces_and_missing_key_release(self):
        session = dict(backend="wayland", xwayland=False, output="HEADLESS-1", compositor="sway", scale=1)
        node = dict(id=18, pid=101, shell="xdg_shell", window=None)
        row = dict(backend="wayland", window=18, pid=101, binary_sha256=self.digest,
                   passed=5, total=5, received_bytes=1092, expected_bytes=1092,
                   hold_repeats=3, hold_released=True)
        (self.root / "forge").mkdir()
        config = self.root / "sway.conf"
        config.write_text("xwayland disable\n")

        def check(display=session, surface=node, result=row):
            (self.root / "wayland-session.json").write_text(json.dumps(display))
            (self.root / "forge/wayland-surface.json").write_text(json.dumps(surface))
            (self.root / "summary.json").write_text(json.dumps({"forge": result}))
            desktop.check_report(self.root, "typing", "forge", self.digest, "wayland")

        check()
        for wrong in (dict(shell="xwayland"), dict(pid=73), dict(id=7), dict(window=500)):
            with self.assertRaises(ValueError):
                check(surface={**node, **wrong})
        for wrong in (dict(backend="x11"), dict(hold_released=False), dict(hold_repeats=0),
                      dict(expected_bytes=1, received_bytes=1)):
            with self.assertRaises(ValueError):
                check(result={**row, **wrong})
        for wrong in (dict(xwayland=True), dict(output="eDP-1")):
            with self.assertRaises(ValueError):
                check(display={**session, **wrong})
        config.write_text("# xwayland disable\nxwayland enable\n")
        with self.assertRaises(ValueError):
            check()

    def test_wayland_commands_route_all_five_cases_without_x11(self):
        args = argparse.Namespace(backend="wayland", pointer_client=self.root / "native-pointer",
                                  jvide_root=self.root, terminal_ime=True, codex=self.binary,
                                  responses_fixture=self.root / "mock.py",
                                  extended_quick_select=False, job_control=False, ember_renderer="wgpu")
        commands = dict(desktop.cases(args, "forge", self.binary))
        self.assertEqual(set(commands), {"typing", "quick-select", "cold-edit-files", "merge-excerpts", "jvide"})
        editor = commands.pop("jvide")
        self.assertIn("--wayland", editor)
        self.assertIn("--terminal-ime", editor)
        self.assertEqual(editor[editor.index("--input-fixtures") + 1], self.root)
        for command in commands.values():
            self.assertEqual(command[command.index("--backend") + 1], "wayland")
            self.assertEqual(command[command.index("--pointer-client") + 1], args.pointer_client)

    def test_job_control_requires_two_interrupts_in_the_selected_mode_and_same_process(self):
        self.args.job_control = True
        commands = dict(desktop.cases(self.args, "forge", self.binary))
        for mode in ("block", "chat"):
            command = commands[f"job-{mode}"]
            self.assertIn("--job-control", command)
            self.assertEqual(command[command.index("--mode") + 1], mode)
            self.assertEqual(command[command.index("--rounds") + 1], "2")
        row = dict(binary_sha256=self.digest, pid=5, backend="x11", mode="chat", passed=2, total=2,
                   launcher=dict(pid=5, ignored=["SIGINT", "SIGQUIT"], blocked=["SIGINT", "SIGQUIT"]),
                   foreground=dict(pid=7, ignored=[], blocked=[], foreground=True,
                                   canonical=True, isig=True, intr="03"))
        folder = self.root / "forge"
        folder.mkdir()
        for number in (1, 2):
            for phase, fields in (("reading", dict(data=f"preflight{number}\n".encode().hex())),
                                  ("interrupt", dict(foreground=True)),
                                  ("resumed", dict(data=f"resume{number}\n".encode().hex()))):
                (folder / f"job-{number}-{phase}.json").write_text(json.dumps(dict(pid=7, **fields)))
        self.report({"forge": row}, "job-chat")
        for change in (dict(mode="block"), dict(binary_sha256="other"), dict(passed=1, total=1),
                       dict(backend="wayland"), dict(pid=6), dict(foreground=row["foreground"] | {"pid": 8})):
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.report({"forge": row | change}, "job-chat")
        (folder / "job-2-resumed.json").write_text((folder / "job-1-resumed.json").read_text())
        with self.assertRaisesRegex(ValueError, "2-resumed"):
            self.report({"forge": row}, "job-chat")

    def test_quick_select_requires_each_case_and_return_to_pty(self):
        self.report({"forge": self.quick}, "quick-select")
        passed = self.quick["passed"]
        for change in (dict(passed=[]), dict(passed=["filtered"], pty_bytes=2),
                       dict(passed=passed[:9] + ["empty"], pty_bytes=11),
                       dict(passed=passed[:-1] + [passed[0]]), dict(pty_bytes=len(passed))):
            with self.assertRaises(ValueError):
                self.report({"forge": {**self.quick, **change}}, "quick-select")

    def test_extended_quick_select_routes_history_and_repeat_checks(self):
        self.args.extended_quick_select = True
        self.args.ember_renderer = "glow"
        commands = dict(desktop.cases(self.args, "ember", self.binary))
        self.assertIn("--history", commands["quick-select-history"])
        self.assertEqual(commands["quick-select-hold"][0].name, "native-quick-select-hold-smoke.py")
        for cmd in commands.values():
            self.assertEqual(cmd[cmd.index("--ember-renderer") + 1], "glow")
        history = dict(binary_sha256=self.digest, passed=desktop.HISTORY_CASES, focus_returned=True)
        self.report({"forge": history}, "quick-select-history")
        for change in (dict(focus_returned=False), dict(passed=desktop.HISTORY_CASES[:-1])):
            with self.assertRaises(ValueError):
                self.report({"forge": {**history, **change}}, "quick-select-history")
        held = dict(binary_sha256=self.digest, passed=desktop.HOLD_CASES, pty_bytes=25,
                    bare_repeats={"1": 2, "n": 3, "Return": 4})
        self.report({"forge": held}, "quick-select-hold")
        for change in (dict(pty_bytes=24), dict(pty_bytes=26), dict(passed=desktop.HOLD_CASES[:-1]),
                       dict(bare_repeats={"1": 2, "n": 8}),
                       dict(bare_repeats={"1": 2, "n": 1, "Return": 6})):
            with self.assertRaises(ValueError):
                self.report({"forge": {**held, **change}}, "quick-select-hold")

    def test_sidebar_needs_evidence_for_the_requested_workflow(self):
        base = dict(sha256=self.digest, status="pass")
        merge = dict(merge_adjacent=True, merge_overlap=True, merged_lines=[42, 49],
                     export_preserved_slots=True, slot_reused=True, merge_preserved_clipboard=True,
                     drop_merged=True)
        edit = dict(cold_edit_selection="main.rs", returned_to_codex=True, same_cli_pty=True,
                    followup_received=True, clipboard_preserved=True)
        for case, evidence, other, wrong in (
                ("merge-excerpts", merge, edit, dict(merged_lines=[42, 45])),
                ("cold-edit-files", edit, merge, dict(cold_edit_selection=""))):
            row = {**base, **evidence}
            self.report({"frontends": {"forge": row}}, case)
            for invalid in (base, {**base, **other}, {**row, "sha256": "other"}, {**row, **wrong}):
                with self.assertRaises(ValueError):
                    self.report({"frontends": {"forge": invalid}}, case)
            for field in evidence:
                with self.subTest(case=case, field=field), self.assertRaises(ValueError):
                    self.report({"frontends": {"forge": {**row, field: False}}}, case)

    def test_visible_followup_is_opt_in_and_requires_two_native_frames(self):
        self.args.codex = self.binary
        self.args.responses_fixture = self.root / "fixture.py"
        self.args.require_visible_followup = True
        commands = dict(desktop.cases(self.args, "forge", self.binary))
        self.assertIn("--require-visible-followup", commands["cold-edit-files"])
        self.assertNotIn("--require-visible-followup", commands["merge-excerpts"])
        row = dict(sha256=self.digest, status="pass", cold_edit_selection="main.rs",
                   returned_to_codex=True, same_cli_pty=True, followup_received=True,
                   clipboard_preserved=True, followup_visible=True)
        (self.root / "forge").mkdir()
        def check(row):
            (self.root / "summary.json").write_text(json.dumps({"frontends": {"forge": row}}))
            desktop.check_report(self.root, "cold-edit-files", "forge", self.digest,
                                 require_visible_followup=True)
        with self.assertRaises(ValueError):
            check(row)
        for name in ("cold-before-followup.png", "cold-followup-visible.png"):
            (self.root / "forge" / name).touch()
        check(row)
        for variant in ({**row, "followup_visible": False},
                        {k: v for k, v in row.items() if k != "followup_visible"}):
            with self.assertRaises(ValueError):
                check(variant)

    def test_both_vim_sessions_need_the_hosts_palette_and_title(self):
        tty = dict(host="Forge", project=1, tui=1, bridge=False, title_offer=True, title_sync=True,
                   focus=True, background="dark", host_background="dark")
        checks = ["Chinese edit", "saved Chinese text", "jvide reopened at 4:5",
                  "same shell and cwd after :wq", "same shell and cwd after :cq 7",
                  "vim-status exit status 0", "jvide-status exit status 7"]
        result = dict(host="forge", display="x11", checks=checks, vim=tty, jvide=tty)
        self.report(result, "jvide")
        for change in (dict(display="wayland"), dict(checks=checks[:-1]), dict(checks=checks[1:]),
                       dict(checks=[s for s in checks if not s.startswith("same shell")])):
            with self.assertRaises(ValueError):
                self.report({**result, **change}, "jvide")
        for session in ("vim", "jvide"):
            for change in (dict(title_offer=False), dict(background="light"), dict(host_background=""),
                           dict(host="other"), dict(bridge=True), dict(project=0)):
                with self.assertRaises(ValueError):
                    self.report({**result, session: {**tty, **change}}, "jvide")

        (self.root / "sway.conf").write_text("xwayland disable\n")
        drag = ["terminal press landed on line 4", "terminal drag across blank rows", "leave visual"]
        ime = ["Wayland candidate anchor follows the terminal caret",
               "visible preedit without editing the buffer", "single terminal Chinese IME commit",
               "undo one terminal IME commit"]

        def verify(extra, pixels=15):
            record = dict(result, display="wayland", checks=checks + extra, ime=dict(changed_pixels=pixels))
            (self.root / "result.json").write_text(json.dumps(record))
            desktop.check_report(self.root, "jvide", "forge", self.digest, "wayland", True)

        verify(drag + ime)
        for evidence in (ime, drag, drag + ime[:-1]):
            with self.assertRaises(ValueError):
                verify(evidence)
        with self.assertRaises(ValueError):
            verify(drag + ime, pixels=0)

    def test_case_failure_preserves_evidence_and_runs_next_case(self):
        def invoke(command, stdout, **kwargs):
            output = Path(command[-1])
            if output.name == "typing":
                print("example failure", file=stdout)
                raise subprocess.CalledProcessError(1, command)
            output.mkdir()
            (output / "summary.json").write_text(json.dumps({"forge": self.quick}))

        with patch.object(subprocess, "run", side_effect=invoke), contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(desktop.run(self.args, {"forge": self.binary}), 1)
        out = self.args.output
        results = json.loads((out / "summary.json").read_text())["forge"]["cases"]
        self.assertEqual(results["typing"]["status"], "fail")
        self.assertEqual(results["quick-select"]["status"], "pass")
        self.assertIn("example failure", (out / "forge/typing.log").read_text())

    def test_chinese_keyboard_setup_is_scoped_to_the_private_vim_session(self):
        destination = self.root / "project's desktop"
        marker = self.root / "mapping"
        fake = self.root / "fake xmodmap"
        fake.write_text('#!/bin/sh\nprintf "%s" "$*" > "$MARKER"\n')
        fake.chmod(0o700)
        with patch.dict(os.environ, VIM9_TEST_VIM="/bin/echo"), \
             patch.object(desktop.shutil, "which", return_value=str(fake)), \
             desktop.vim_environment(destination) as env:
            vim = Path(env["VIM9_TEST_VIM"])
            self.assertEqual(os.environ["VIM9_TEST_VIM"], "/bin/echo")
            fixture = dict(MARKER=str(marker), TEST_TERMINAL="1",
                           TEST_ROOT=str(destination / "project"), DISPLAY=":99")
            subprocess.run([vim.with_name("Xvfb"), "-displayfd", "3"], env=fixture, check=True)
            self.assertEqual(marker.read_text(), "-noreset -displayfd 3")
            marker.unlink()
            for wrong in (dict(TEST_ROOT="/"), dict(TEST_TERMINAL="0"), dict(DISPLAY="remote:1")):
                result = subprocess.run([vim], env={**fixture, **wrong})
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(marker.exists())
            self.assertEqual(subprocess.check_output([vim, "a b.py"], env=fixture), b"a b.py\n")
            for symbol in ("U4E2D", "U6587"):
                self.assertIn(symbol, marker.read_text())
        self.assertFalse(vim.exists())

    def test_nested_runner_never_reuses_the_callers_display(self):
        inherited = dict(DISPLAY=":1", WAYLAND_DISPLAY="wayland-1", WAYLAND_SOCKET="6",
                         SWAYSOCK="/user/sway", PYTHONOPTIMIZE="1",
                         DBUS_SESSION_BUS_ADDRESS="existing", JTERM_PRIVATE_PTY_TEST="1",
                         JTERM_PRIVATE_QUICK_SELECT_TEST="1", JTERM_PRIVATE_CLIPBOARD_TEST="1")
        with patch.dict(os.environ, inherited):
            env = desktop.driver_environment()
            self.assertTrue(inherited.keys().isdisjoint(env))
            self.assertEqual(os.environ["DISPLAY"], ":1")


if __name__ == "__main__":
    unittest.main()
