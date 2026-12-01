"""Guard, locator and isolated subprocess tests; no native GUI execution claim."""
import copy
import csv
import io
import os
from pathlib import Path
import select
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest import mock
import tomllib

import rust_ui as ui


def tsv(lines):
    output = io.StringIO()
    writer = csv.writer(output, delimiter="\t", lineterminator="\n")
    writer.writerow(("level", "page_num", "block_num", "par_num", "line_num", "word_num",
                     "left", "top", "width", "height", "conf", "text"))
    for line, words in enumerate(lines, 1):
        left = 40
        for number, word in enumerate(words, 1):
            width = max(8, len(word) * 12)
            writer.writerow((5, 1, 1, 1, line, number, left, line * 40, width, 24, 96, word))
            left += width + 10
    return output.getvalue()


def fact(app, *, sequence=3, revision=None):
    host = app + "-12345678-1234-4234-8234-123456789abc"
    task = f"{host}-12345678-1234-4234-8234-123456789def-{sequence}" if app == "ember" else f"{host}:pane-0:task-{sequence}"
    return {"boot_id": "boot", "host_id": host, "host_incarnation": 1, "task_id": task,
            "project_id": "alpha", "revision": sequence if revision is None else revision,
            "status": "failed", "observed_at_ms": 1500}


class RustGuards(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="eva-rust-ui-unit-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.root.chmod(0o700)

    def session(self, app):
        env = {"XDG_RUNTIME_DIR": str(self.root), "DISPLAY": ":0", "DBUS_SESSION_BUS_ADDRESS": "foreign",
               "AT_SPI_BUS_ADDRESS": "foreign", "WAYLAND_DISPLAY": "foreign", "JSH_REAL_HOME": "/foreign",
               "JSH_EXECUTION_JOURNAL_PATH": "/foreign/journal", "JSH_AI_AUTO_CONTINUE": "true"}
        for key, name in (("HOME", "user"), ("XDG_CONFIG_HOME", "config"), ("XDG_CACHE_HOME", "cache"),
                          ("XDG_DATA_HOME", "data"), ("XDG_STATE_HOME", "state")):
            (self.root / name).mkdir(exist_ok=True)
            env[key] = str(self.root / name)
        (self.root / "bin").mkdir(exist_ok=True)
        jsh = self.root / "bin/jsh"
        jsh.write_text("frozen test executable identity\n")
        directory = self.root / "config" / app
        directory.mkdir(exist_ok=True)
        (directory / "config.toml").write_text('shell = "/bin/sh"\n[unrelated]\nvalue = "retained"\n')
        return SimpleNamespace(root=self.root, env=env, host_processes={}, binaries={"jsh": jsh}, shell_programs={})

    def test_configuration_requires_private_frozen_jsh_and_preserves_tables(self):
        inherited = dict(os.environ)
        for app in ("ember", "frost"):
            with self.subTest(app=app):
                session = self.session(app)
                proof = ui.configure_session(session, app)
                data = tomllib.loads(Path(proof["config"]).read_text())
                self.assertEqual(data["shell"], str(session.binaries["jsh"]))
                self.assertEqual(data["terminal_mode"], "block")
                self.assertEqual(proof["terminal_mode"], "block")
                self.assertTrue(data["experimental_task_sidebar"] and data["eva_companion_enabled"])
                self.assertTrue(data["ai_enabled"] and data["ai_share_command_context"])
                self.assertEqual(data["unrelated"], {"value": "retained"})
                self.assertEqual(proof["shell_sha256"], ui.digest(session.binaries["jsh"]))
                for key in ("DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "AT_SPI_BUS_ADDRESS", "WAYLAND_DISPLAY", "JSH_REAL_HOME"):
                    self.assertNotIn(key, session.env)
                self.assertFalse(any(key.startswith("JSH_") for key in session.env))
        self.assertEqual(dict(os.environ), inherited)

    def test_configuration_rejects_foreign_home_shell_or_running_gui(self):
        for corruption in ("home", "shell", "running"):
            with self.subTest(corruption=corruption):
                session = self.session("frost")
                if corruption == "home":
                    session.env["HOME"] = str(self.root.parent)
                elif corruption == "shell":
                    session.binaries["jsh"] = Path("/bin/sh")
                else:
                    session.host_processes["frost"] = object()
                with self.assertRaises(RuntimeError):
                    ui.configure_session(session, "frost")

    def test_ocr_matches_whole_words_in_one_line_and_scales_coordinates(self):
        text = tsv([["Ask", "Eva", "·", "Enter", "to", "send"], ["Create", "isolated", "task"]])
        matches = ui.phrase_boxes(text, "Ask Eva Enter to send")
        self.assertEqual(len(matches), 1)
        self.assertEqual(matches[0][0:2], (20.0, 20.0))
        self.assertEqual(matches[0][3], 32.0)
        self.assertEqual(ui.phrase_boxes(tsv([["Create", "isolated"], ["task"]]), "Create isolated task"), [])
        self.assertEqual(ui.phrase_boxes(tsv([["Recreate", "task"]]), "Create task"), [])
        self.assertEqual(ui.phrase_boxes(tsv([["Describe", "the", "Goal"]]), "Goal", whole_line=True), [])
        self.assertEqual(len(ui.phrase_boxes(tsv([["Goal"]]), "Goal", whole_line=True)), 1)

    def test_duplicate_and_outside_pixel_targets_fail_closed(self):
        boxes = ui.phrase_boxes(tsv([["Approve"], ["Approve"]]), "Approve")
        with self.assertRaisesRegex(RuntimeError, "ambiguous"):
            ui.unique_box(boxes, 1400, 1000)
        with self.assertRaisesRegex(RuntimeError, "outside"):
            ui.unique_box([(20, 10, 1500, 30)], 1400, 1000)
        self.assertIsNone(ui.unique_box([], 1400, 1000))
        with self.assertRaises(RuntimeError):
            ui.editor_point((20, 5, 80, 20), 1400, 1000, above=True)
        self.assertEqual(ui.editor_point((20, 100, 80, 116), 1400, 1000, above=True), (100, 76))
        self.assertEqual(ui.editor_point((20, 100, 80, 116), 1400, 1000), (100, 132))

    def test_actual_host_task_formats_and_frost_advanced_completion_revision(self):
        for app, row in (("ember", fact("ember")), ("frost", fact("frost", revision=4))):
            with self.subTest(app=app):
                self.assertEqual(ui.fresh_failed_fact({"schema": 1, "results": [row]}, app, set(), 1000), row)
                self.assertIsNone(ui.fresh_failed_fact({"schema": 1, "results": [row]}, app, {ui.fact_key(row)}, 1000))
        self.assertIsNone(ui.fresh_failed_fact({"schema": 1, "results": [fact("ember", revision=4)]}, "ember", set(), 1000))
        self.assertIsNone(ui.fresh_failed_fact({"schema": 1, "results": [fact("frost", sequence=5, revision=4)]}, "frost", set(), 1000))

    def test_stale_foreign_malformed_and_ambiguous_facts_do_not_bind(self):
        base = fact("frost", revision=4)
        changes = ({"status": "succeeded"}, {"observed_at_ms": 999}, {"revision": True},
                   {"host_id": "frost-not-a-host-uuid"}, {"task_id": "another-task"},
                   {"task_id": base["host_id"] + "-pane-0-3"}, {"task_id": "gtk-shell:" + base["task_id"]})
        for change in changes:
            row = base | change
            with self.subTest(change=change):
                self.assertIsNone(ui.fresh_failed_fact({"schema": 1, "results": [row]}, "frost", set(), 1000))
        self.assertIsNone(ui.fresh_failed_fact({"schema": 1, "results": [base]}, "ember", set(), 1000))
        with self.assertRaisesRegex(RuntimeError, "more than one"):
            ui.fresh_failed_fact({"schema": 1, "results": [base, fact("frost", sequence=4)]}, "frost", set(), 1000)
        with self.assertRaisesRegex(RuntimeError, "schema"):
            ui.fresh_failed_fact({"results": []}, "frost", set(), 1000)

    def test_clipboard_read_requires_new_exact_unicode_text_on_private_display(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.xclip = "/usr/bin/xclip"
        driver.directory = self.root
        state, calls = {}, []
        text = "Exact 中文 title\nPreserved multiline goal"
        def install(command, **kwargs):
            state["sentinel"] = kwargs["input"]
            self.assertEqual(kwargs["env"], {"DISPLAY": ":12345"})
            self.assertEqual(Path(kwargs["stderr"].name), self.root / "clipboard-write.stderr.log")
            self.assertTrue(kwargs["check"])
            self.assertEqual(kwargs["timeout"], 5)
        def command(*args, **kwargs):
            calls.append(args)
            return SimpleNamespace(returncode=0, stdout=state["sentinel"] if len(calls) == 1 else text)
        driver.session = SimpleNamespace(env={"DISPLAY": ":12345"}, command=command)
        driver._keys = mock.Mock()
        with mock.patch.object(ui.subprocess, "run", side_effect=install):
            self.assertEqual(driver._copied_text(), text)
        self.assertEqual(len(calls), 2)
        driver._keys.assert_called_once_with("ctrl+a", "ctrl+c")

    @unittest.skipUnless(hasattr(os, "fork") and hasattr(os, "pidfd_open"), "Linux process ownership regression")
    def test_clipboard_background_owner_keeps_stderr_without_blocking_copy(self):
        # Model xclip's real fork/exit ownership behavior, without an X server.
        # The background owner must remain alive until the UI copy occurs; a
        # stderr PIPE makes the actual _copied_text() time out before that copy.
        selection, ready, release, pid_path = (self.root / name for name in
                                              ("selection", "owner-ready", "owner-release", "owner-pid"))
        executable = self.root / "clipboard-owner"
        executable.write_text(f"""#!{sys.executable}
import os, sys, time
from pathlib import Path
selection = Path({str(selection)!r})
ready = Path({str(ready)!r})
release = Path({str(release)!r})
pid_path = Path({str(pid_path)!r})
assert sys.argv[1:] == ['-selection', 'clipboard', '-in']
selection.write_text(sys.stdin.read())
pid = os.fork()
if pid:
    pid_path.write_text(str(pid))
    os._exit(0)
os.write(2, b'background clipboard owner\\n')
ready.touch()
deadline = time.monotonic() + 10
while not release.exists() and time.monotonic() < deadline:
    time.sleep(.01)
os._exit(0)
""")
        executable.chmod(0o700)
        driver = object.__new__(ui.RustCreationUI)
        driver.xclip, driver.directory = str(executable), self.root
        copied_text = "Exact 中文 title\nPreserved multiline goal"
        def keys(*args):
            self.assertEqual(args, ("ctrl+a", "ctrl+c"))
            deadline = time.monotonic() + 2
            while not ready.exists() and time.monotonic() < deadline:
                time.sleep(.01)
            self.assertTrue(ready.exists(), "real background owner did not start")
            self.assertFalse(release.exists())
            self.assertTrue(selection.read_text().startswith("eva-private-clipboard-"))
            os.kill(int(pid_path.read_text()), 0)
            selection.write_text(copied_text)
            release.touch()
        def command(*args, **kwargs):
            self.assertEqual(args, (str(executable), "-selection", "clipboard", "-out"))
            return SimpleNamespace(returncode=0, stdout=selection.read_text())
        driver._keys = keys
        driver.session = SimpleNamespace(env={"DISPLAY": ":synthetic-private"}, command=command)
        try:
            self.assertEqual(driver._copied_text(), copied_text)
            self.assertEqual((self.root / "clipboard-write.stderr.log").read_text(),
                             "background clipboard owner\n")
        finally:
            release.touch()
            if pid_path.exists():
                try:
                    pidfd = os.pidfd_open(int(pid_path.read_text()))
                except ProcessLookupError:
                    pass
                else:
                    try:
                        poll = select.poll()
                        poll.register(pidfd, select.POLLIN)
                        self.assertTrue(poll.poll(2000), "background clipboard owner did not exit")
                    finally:
                        os.close(pidfd)

    def test_ember_uses_existing_real_block_submit_without_duplicate_enter(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver.instance = "ember", "original"
        driver._assert_live = mock.Mock()
        driver.session = SimpleNamespace(submit_ember_shell=mock.Mock(), focus=mock.Mock())
        driver._type, driver._keys = mock.Mock(), mock.Mock()
        command = "cd /private/repository && /private/bin/source-command"
        self.assertEqual(driver._submit_source_command(command), "ember_block_submit_button")
        driver._assert_live.assert_called_once_with()
        driver.session.submit_ember_shell.assert_called_once_with("original", command)
        driver.session.focus.assert_not_called()
        driver._type.assert_not_called()
        driver._keys.assert_not_called()

    def test_ember_submit_failure_does_not_fall_back_to_a_second_command(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver.instance = "ember", "original"
        driver._assert_live = mock.Mock()
        driver.session = SimpleNamespace(submit_ember_shell=mock.Mock(side_effect=RuntimeError("real editor unavailable")))
        driver._type, driver._keys = mock.Mock(), mock.Mock()
        with self.assertRaisesRegex(RuntimeError, "real editor unavailable"):
            driver._submit_source_command("actual command")
        driver._type.assert_not_called()
        driver._keys.assert_not_called()

    def test_frost_types_then_submits_once_through_real_terminal_key_route(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver.instance = "frost", "original"
        driver._assert_live = mock.Mock()
        order = mock.Mock()
        driver.session = SimpleNamespace(focus=order.focus, submit_ember_shell=mock.Mock())
        driver._type, driver._keys = order.type, order.keys
        self.assertEqual(driver._submit_source_command("actual command"), "frost_block_terminal_keys")
        self.assertEqual(order.mock_calls, [mock.call.focus("original"), mock.call.type("actual command"),
                                           mock.call.keys("Return")])
        driver.session.submit_ember_shell.assert_not_called()

    def test_save_click_is_once_and_returns_before_persistence_or_other_gui_queries(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver.reviewed, driver.saved = "frost", "observed-operation", False
        driver._locate = mock.Mock(return_value=(20, 40, 120, 70))
        driver._click_point = mock.Mock(return_value={"action": "create_task_clicked"})
        driver._scan = mock.Mock(side_effect=AssertionError("no post-save GUI query"))
        result = driver.save()
        self.assertEqual(result["operation_id"], "observed-operation")
        self.assertIs(result["persistence_confirmed"], False)
        driver._locate.assert_called_once_with("Create task", scroll=True)
        driver._click_point.assert_called_once_with((70, 55), "create_task_clicked")
        driver._scan.assert_not_called()
        with self.assertRaises(RuntimeError):
            driver.save()

    def test_unreadable_pixels_cannot_claim_draft_absence(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver._width, driver._height = "frost", 1400, 1000
        driver._scan = mock.Mock()
        driver._record = mock.Mock()
        driver._archive_scan = mock.Mock(return_value={})
        driver._tsv = tsv([])
        with self.assertRaisesRegex(RuntimeError, "cannot establish draft absence"):
            driver.draft_visible()
        driver._tsv = tsv([["Agent", "workspace"]])
        self.assertFalse(driver.draft_visible())
        driver._tsv = tsv([["Agent", "workspace"], ["Continue", "draft"]])
        self.assertTrue(driver.draft_visible())
        driver._tsv = tsv([["New", "project", "task"]])
        self.assertTrue(driver.draft_visible())


if __name__ == "__main__":
    unittest.main()
