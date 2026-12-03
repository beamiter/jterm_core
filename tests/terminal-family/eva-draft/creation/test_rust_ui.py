"""Guard, locator and isolated subprocess tests; no native GUI execution claim."""
import copy
import csv
import io
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest import mock
import tomllib

import rust_ui as ui


def tsv(lines, *, left_offsets=None):
    output = io.StringIO()
    writer = csv.writer(output, delimiter="\t", lineterminator="\n")
    writer.writerow(("level", "page_num", "block_num", "par_num", "line_num", "word_num",
                     "left", "top", "width", "height", "conf", "text"))
    for line, words in enumerate(lines, 1):
        left = (left_offsets or {}).get(line, 40)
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

    def test_toolbar_selector_uses_only_unique_owned_top_right_pixels(self):
        # The helper fixture emits scale2 coordinates; multiply by2 to represent
        # the toolbar's actual scale4 OCR, retaining its real line structure.
        data = tsv([["Eva"]], left_offsets={1: 6000})
        self.assertEqual(ui.toolbar_eva_box(data, 1600, 1050), (1500, 10, 1509, 16))
        with self.assertRaisesRegex(RuntimeError, "no unique Eva"):
            ui.toolbar_eva_box(tsv([["Eva"]]), 1600, 1050)
        duplicate = tsv([["Eva"], ["Eva"]], left_offsets={1: 6000, 2: 6100})
        with self.assertRaisesRegex(RuntimeError, "ambiguous"):
            ui.toolbar_eva_box(duplicate, 1600, 1050)
        below = tsv([[] for _ in range(8)] + [["Eva"]], left_offsets={9: 6000})
        with self.assertRaisesRegex(RuntimeError, "no unique Eva"):
            ui.toolbar_eva_box(below, 1600, 1050)

    def test_saved_frost_row_requires_exact_reviewed_title_and_adjacent_created(self):
        ready = tsv([["EvaCreation"], ["Claude", "Created"], ["Ready", "to", "start"], ["Start", "Claude"]], left_offsets={1:2600, 2:2600, 3:2600, 4:2600})
        self.assertTrue(ui.frost_saved_row_ready(ready, "EvaCreation", 1600, 1050, 1300, "claude"))
        self.assertFalse(ui.frost_saved_row_ready(ready, "Other task", 1600, 1050, 1300, "claude"))
        sidebar = tsv([["EvaCreation"], ["Claude", "Created"]])
        self.assertFalse(ui.frost_saved_row_ready(sidebar, "EvaCreation", 1600, 1050, 1300, "claude"))
        distant = tsv([["EvaCreation"]]+[[] for _ in range(8)]+[["State", "Created"]], left_offsets={1:2600, 10:2600})
        self.assertFalse(ui.frost_saved_row_ready(distant, "EvaCreation", 1600, 1050, 1300, "claude"))
        busy = ready + tsv([["Creating", "worktree"]], left_offsets={1:2600}).split("\n",1)[1]
        self.assertFalse(ui.frost_saved_row_ready(busy, "EvaCreation", 1600, 1050, 1300, "claude"))

    def test_saved_frost_row_rejects_out_of_window_status_and_missing_start_controls(self):
        ready = tsv([["EvaCreation"], ["Claude", "Created"], ["Ready", "to", "start"], ["Start", "Claude"]], left_offsets={1:2600,2:2600,3:2600,4:2600})
        missing_start = tsv([["EvaCreation"], ["Claude", "Created"], ["Ready", "to", "start"]], left_offsets={1:2600,2:2600,3:2600})
        self.assertFalse(ui.frost_saved_row_ready(missing_start, "EvaCreation", 1600, 1050, 1300, "claude"))
        outside = ready.replace("\t2682\t80", "\t3202\t80")
        with self.assertRaisesRegex(RuntimeError, "outside"):
            ui.frost_saved_row_ready(outside, "EvaCreation", 1600, 1050, 1300, "claude")
        self.assertFalse(ui.frost_saved_row_ready(ready, "EvaCreation", 1600, 1050, 1300, "codex"))

    def test_saved_ember_row_requires_exact_body_title_adjacent_provider_created(self):
        ready = tsv([["EvaCreation"], ["Claude", "Created"], ["Ready", "to", "start"], ["Start", "Claude"]], left_offsets={1:800,2:800,3:800,4:800})
        self.assertTrue(ui.ember_saved_row_ready(ready, "EvaCreation", 1600, 1050, "claude"))
        self.assertFalse(ui.ember_saved_row_ready(ready, "Other", 1600, 1050, "claude"))
        self.assertFalse(ui.ember_saved_row_ready(ready, "EvaCreation", 1600, 1050, "codex"))
        sidebar = tsv([["EvaCreation"], ["Claude", "Created"], ["Ready", "to", "start"], ["Start", "Claude"]])
        self.assertFalse(ui.ember_saved_row_ready(sidebar, "EvaCreation", 1600, 1050, "claude"))
        for label in (["New", "Agent", "task"], ["Preparing", "the", "isolated", "task"], ["Create", "isolated", "task"]):
            busy = ready + tsv([label], left_offsets={1:800}).split("\n",1)[1]
            self.assertFalse(ui.ember_saved_row_ready(busy, "EvaCreation", 1600, 1050, "claude"))
        self.assertFalse(ui.ember_saved_row_ready("", "EvaCreation", 1600, 1050, "claude"))
        missing = tsv([["EvaCreation"], ["Claude", "Created"], ["Ready", "to", "start"]], left_offsets={1:800,2:800,3:800})
        self.assertFalse(ui.ember_saved_row_ready(missing, "EvaCreation", 1600, 1050, "claude"))
        duplicate = tsv([["EvaCreation"], ["Claude", "Created"], ["Ready", "to", "start"], ["Start", "Claude"], ["EvaCreation"], ["Claude", "Created"], ["Ready", "to", "start"], ["Start", "Claude"]], left_offsets={i:800 for i in range(1,9)})
        with self.assertRaisesRegex(RuntimeError, "ambiguous"):
            ui.ember_saved_row_ready(duplicate, "EvaCreation", 1600, 1050, "claude")

    def test_ember_save_wait_reuses_archived_second_scan_without_new_capture(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver.saved = "ember", True
        driver._width, driver._height = 1600, 1050
        driver._tsv = tsv([["EvaCreation"], ["Claude", "Created"], ["Ready", "to", "start"], ["Start", "Claude"]], left_offsets={1:800,2:800,3:800,4:800})
        driver.draft_visible = mock.Mock(side_effect=[True, False])
        driver._scan, driver._record = mock.Mock(), mock.Mock()
        driver._archive_scan = mock.Mock(return_value={})
        with mock.patch.object(ui.time, "sleep"):
            self.assertIs(driver.wait_for_saved_draft_absence("EvaCreation", "claude"), False)
        driver._scan.assert_not_called()
        self.assertEqual(driver.draft_visible.call_count, 2)
        driver._record.assert_called_once()

    def test_toolbar_click_archive_preserves_raw_ocr_scale_and_full_frame(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.directory = self.root
        (self.root / "current.png").write_bytes(b"owned full frame")
        (self.root / "current.tsv").write_text(tsv([["Eva"]]))
        driver.actions, driver.screenshots = [], {}
        driver._current_ocr_scale, driver._ocr_crop = 4, (0,0,1600,80)
        proof = driver._archive_scan("toolbar")
        self.assertEqual(proof["ocr"]["scale"], 4)
        self.assertEqual(proof["ocr"]["crop_bounds"], [0,0,1600,80])
        self.assertEqual(Path(proof["image"]["path"]).read_bytes(), b"owned full frame")

    def test_frost_save_wait_observes_real_absence_and_ready_title_before_replay(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver.saved = "frost", True
        driver._width, driver._height, driver._draft_left = 1600, 1050, 1300
        driver._tsv = tsv([["EvaCreation"], ["Claude", "Created"], ["Ready", "to", "start"], ["Start", "Claude"]], left_offsets={1:2600, 2:2600, 3:2600, 4:2600})
        driver.draft_visible = mock.Mock(side_effect=[True, True, False])
        driver._scan, driver._record = mock.Mock(), mock.Mock()
        driver._archive_scan = mock.Mock(return_value={})
        with mock.patch.object(ui.time, "sleep"):
            self.assertIs(driver.wait_for_saved_draft_absence("EvaCreation", "claude"), False)
        self.assertEqual(driver.draft_visible.call_count, 3)
        driver._record.assert_called_once_with("successful_save_ui_observed", draft_visible=False,
                                               saved_title="EvaCreation", saved_provider="claude", created_row=True)
        driver._scan.assert_not_called()
        driver.saved = False
        with self.assertRaisesRegex(RuntimeError, "single Save"):
            driver.wait_for_saved_draft_absence("EvaCreation", "claude")
        driver.app, driver.saved = "foreign", True
        with self.assertRaisesRegex(RuntimeError, "Rust Save"):
            driver.wait_for_saved_draft_absence("EvaCreation", "claude")

    def test_frost_save_wait_cannot_promote_absence_without_ready_saved_task(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver.saved = "frost", True
        driver._width, driver._height, driver._draft_left = 1600, 1050, 1300
        driver._tsv = tsv([["Agent", "workspace"]], left_offsets={1:2600})
        driver.draft_visible, driver._scan = mock.Mock(return_value=False), mock.Mock()
        driver._record = mock.Mock()
        with mock.patch.object(ui.time, "monotonic", side_effect=[0,0,0,16]), mock.patch.object(ui.time,"sleep"):
            with self.assertRaisesRegex(TimeoutError, "successful Save"):
                driver.wait_for_saved_draft_absence("EvaCreation", "claude")
        driver._record.assert_not_called()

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

    def test_dual_rust_preparation_keeps_receiver_when_source_is_prepared_last(self):
        session = self.session("frost")
        (self.root / "config/ember").mkdir()
        (self.root / "config/ember/config.toml").write_text('shell = "/bin/sh"\n')
        # This is run_case's real ordering: receiver, source, then GUI launch.
        ui.configure_session(session, "frost")
        ui.configure_session(session, "ember")
        self.assertEqual(session._rust_creation_prepared_apps, {"ember", "frost"})
        self.assertEqual(session.shell_programs, {app: str(session.binaries["jsh"])
                                                for app in ("ember", "frost")})
        session.window_pids = {"source": 101, "receiver": 202}
        session.windows = {"source": "owned-source", "receiver": "owned-receiver"}
        with mock.patch.object(ui, "private_environment", return_value=self.root), \
             mock.patch.object(ui.shutil, "which", side_effect=lambda name: "/usr/bin/" + name), \
             mock.patch.object(ui.RustCreationUI, "_assert_live", autospec=True) as live, \
             mock.patch.object(ui.RustCreationUI, "_record"):
            source = ui.RustCreationUI(session, "ember", instance="source")
            receiver = ui.RustCreationUI(session, "frost", instance="receiver")
        self.assertEqual((source.pid, receiver.pid), (101, 202))
        self.assertEqual((source.window, receiver.window), ("owned-source", "owned-receiver"))
        self.assertEqual([call.args[0] for call in live.call_args_list], [source, receiver],
                         "both adapters must still perform their existing live ownership checks")

    def test_other_prepared_rust_app_never_admits_an_unprepared_app(self):
        session = self.session("frost")
        ui.configure_session(session, "frost")
        with mock.patch.object(ui.RustCreationUI, "_assert_live") as live:
            with self.assertRaisesRegex(RuntimeError, "prepare this private Rust app"):
                ui.RustCreationUI(session, "ember")
        live.assert_not_called()
        self.assertEqual(session._rust_creation_prepared_apps, {"frost"})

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

    def test_ocr_timeout_recaptures_and_publishes_only_the_completed_sample(self):
        frames = [self.root / "first.png", self.root / "fresh.png"]
        result = tsv([["Create", "isolated", "task"]])
        driver = object.__new__(ui.RustCreationUI)
        driver.directory, driver.ocr, driver._scan_number = self.root, "/usr/bin/tesseract", 0
        driver._prepare_ocr_frame = mock.Mock(side_effect=frames)
        driver._record = mock.Mock()
        driver.session = SimpleNamespace(command=mock.Mock(side_effect=[
            subprocess.TimeoutExpired([driver.ocr, str(frames[0])], 12),
            SimpleNamespace(stdout=result),
        ]))

        driver._scan(psm=6, deadline=time.monotonic() + 2)

        self.assertEqual(driver._prepare_ocr_frame.call_count, 2)
        for call, frame in zip(driver.session.command.call_args_list, frames):
            self.assertEqual(call.args[:5], (driver.ocr, str(frame), "stdout", "--psm", "6"))
            self.assertGreater(call.kwargs["timeout"], 0)
            self.assertLessEqual(call.kwargs["timeout"], 2)
        driver._record.assert_called_once_with("rendered_ocr_timeout", psm=6, retry=True)
        self.assertEqual(driver._scan_number, 1)
        self.assertEqual((self.root / "current.tsv").read_text(), result)
        self.assertEqual(len(ui.phrase_boxes(driver._tsv, "Create isolated task")), 1)

    def test_ocr_timeout_twice_stops_without_publishing_observation(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.directory, driver.ocr, driver._scan_number = self.root, "/usr/bin/tesseract", 0
        driver._prepare_ocr_frame = mock.Mock(return_value=self.root / "frame.png")
        driver._record = mock.Mock()
        driver.session = SimpleNamespace(command=mock.Mock(
            side_effect=subprocess.TimeoutExpired([driver.ocr, "frame.png"], 12),
        ))

        with self.assertRaises(subprocess.TimeoutExpired):
            driver._scan()

        self.assertEqual(driver._prepare_ocr_frame.call_count, 2)
        self.assertEqual(driver._scan_number, 0)
        self.assertFalse((self.root / "current.tsv").exists())
        self.assertEqual(driver._record.call_args_list, [
            mock.call("rendered_ocr_timeout", psm=11, retry=True),
            mock.call("rendered_ocr_timeout", psm=11, retry=False),
        ])

    def test_both_rust_frontends_open_the_owned_native_eva_toolbar(self):
        for app in ui.APPS:
            with self.subTest(app=app):
                actions = []
                fixture = SimpleNamespace(
                    app=app, instance="original",
                    session=SimpleNamespace(focus=lambda instance: actions.append(("focus", instance))),
                    _open_native_eva_toolbar=lambda: actions.append(("click", "Eva")),
                    _scroll_point=(12, 15),
                    _locate=lambda label, *, scroll: actions.append(("locate", label, scroll)),
                    screenshot=lambda label: actions.append(("screenshot", label)),
                )
                ui.RustCreationUI.open_work_card(fixture)
                self.assertEqual(actions, [
                    ("focus", "original"), ("click", "Eva"),
                    ("locate", "Ask Eva Enter to send", True), ("screenshot", "eva-work-card"),
                ])
                self.assertIsNone(fixture._scroll_point)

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
        driver._assert_live = mock.Mock()
        with mock.patch.object(ui.subprocess, "run", side_effect=install):
            self.assertEqual(driver._copied_text(), text)
        self.assertEqual(len(calls), 2)
        self.assertEqual(driver._keys.call_args_list, [mock.call("ctrl+a"), mock.call("ctrl+c")])

    def test_delayed_selection_retries_only_read_only_copy_until_fresh_text(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.xclip, driver.directory = "/usr/bin/xclip", self.root
        driver._assert_live = mock.Mock()
        state = {"copies": 0}
        def keys(*values):
            if values == ("ctrl+c",):
                state["copies"] += 1
        def install(command, **kwargs):
            state["sentinel"] = kwargs["input"]
        def command(*args, **kwargs):
            return SimpleNamespace(returncode=0, stdout="Fresh exact goal" if state["copies"] >= 2 else state["sentinel"])
        driver._keys = mock.Mock(side_effect=keys)
        driver.session = SimpleNamespace(env={"DISPLAY": ":private"}, command=command)
        with mock.patch.object(ui.subprocess, "run", side_effect=install):
            self.assertEqual(driver._copied_text(), "Fresh exact goal")
        self.assertEqual(driver._keys.call_args_list, [mock.call("ctrl+a"), mock.call("ctrl+c"), mock.call("ctrl+c")])
        driver._assert_live.assert_called()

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
            self.assertIn(args, (("ctrl+a",), ("ctrl+c",)))
            if args == ("ctrl+a",):
                return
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
        driver._assert_live = mock.Mock()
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
        driver._locate.assert_called_once_with("Create task", scroll=True, task_pane=True)
        driver._click_point.assert_called_once_with((70, 55), "create_task_clicked")
        driver._scan.assert_not_called()
        with self.assertRaises(RuntimeError):
            driver.save()

    def test_frost_save_tries_both_layouts_within_the_reviewed_pane(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver.reviewed, driver.saved = "frost", "observed-operation", False
        driver._width, driver._height = 1400, 1050
        frames = iter([tsv([]), tsv([["Create", "task"]])])

        def scan(**_):
            driver._tsv = next(frames)

        driver._scan = mock.Mock(side_effect=scan)
        driver._click_point = mock.Mock(return_value={"action": "create_task_clicked"})
        with mock.patch.object(ui.time, "sleep"):
            driver.save()
        self.assertEqual(
            [(call.kwargs["psm"], call.kwargs["task_pane"]) for call in driver._scan.call_args_list],
            [(11, True), (6, True)],
        )
        driver._click_point.assert_called_once()

    def test_native_click_dispatches_pointer_motion_before_press(self):
        driver = object.__new__(ui.RustCreationUI)
        driver._width, driver._height, driver.window = 1400, 1000, 42
        driver._assert_live = mock.Mock()
        driver._archive_scan = mock.Mock(return_value={})
        driver._record = mock.Mock()
        driver.session = SimpleNamespace(command=mock.Mock())
        driver._click_point((1180, 374), "task_goal_focused")
        driver.session.command.assert_called_once_with(
            "xdotool", "mousemove", "--window", "42", "1180", "374",
            "sleep", ".15", "mousedown", "1", "sleep", ".08", "mouseup", "1", "sleep", ".15")

    def test_frost_reviews_exact_fields_with_goal_click_inside_editor(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver.root, driver._width, driver._height = "frost", self.root, 1400, 1000
        repository = self.root / "repository"
        repository.mkdir()
        handoff = {"operation_id": "observed-operation", "title": "Exact title", "goal": "Exact multiline\ngoal"}
        driver._draft_heading = mock.Mock(return_value=(1100, 100, 1250, 120))
        driver._editor = mock.Mock()
        driver._locate = mock.Mock(return_value=(1100, 340, 1140, 350))
        driver._click_point, driver._select_provider = mock.Mock(), mock.Mock()
        driver._copied_text = mock.Mock(side_effect=[handoff["title"], handoff["goal"], str(repository), str(repository)])
        driver._type = mock.Mock(side_effect=AssertionError("prefilled exact fields must not be rewritten"))
        driver.screenshot, driver._record = mock.Mock(), mock.Mock()
        driver.review_draft(handoff, repository)
        driver._click_point.assert_called_once_with((1180, 374), "task_goal_focused")
        driver._select_provider.assert_called_once()
        driver._locate.assert_called_with("Create task", scroll=True, task_pane=True)
        driver._type.assert_not_called()
        self.assertEqual(driver.reviewed, handoff["operation_id"])

    def heading_driver(self, frames):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver._width, driver._height = "frost", 1400, 1000
        driver._tsv = ""
        def scan(**_):
            driver._tsv = frames.pop(0)
        driver._scan = mock.Mock(side_effect=scan)
        driver._click_point = mock.Mock()
        driver._locate = mock.Mock(return_value=(10, 20, 150, 40))
        return driver

    def test_current_frost_composer_never_toggles_the_eva_card(self):
        driver = self.heading_driver([tsv([["New", "project", "task"], ["Ask", "Eva", "Enter", "to", "send"], ["Close"]])])
        self.assertIsNotNone(driver._draft_heading())
        driver._click_point.assert_not_called()
        driver._locate.assert_not_called()

    def test_archived_frost_closes_only_the_observed_eva_card_before_review(self):
        driver = self.heading_driver([tsv([["Ask", "Eva", "Enter", "to", "send"], ["Close"]])])
        self.assertEqual(driver._draft_heading(), (10, 20, 150, 40))
        driver._click_point.assert_called_once()
        self.assertEqual(driver._click_point.call_args.args[1], "eva_card_closed_to_reveal_draft")
        driver._locate.assert_called_once_with("New project task", scroll=True)

    def test_unreadable_or_unrelated_close_cannot_hide_another_surface(self):
        for frames in ([tsv([]), tsv([["Close"]])], [tsv([["Close"]]), tsv([["Close"]])]):
            with self.subTest(frames=frames):
                driver = self.heading_driver(frames)
                driver._draft_heading()
                driver._click_point.assert_not_called()
        driver = self.heading_driver([tsv([["Ask", "Eva", "Enter", "to", "send"], ["Close"], ["Close"]])])
        with self.assertRaisesRegex(RuntimeError, "ambiguous"):
            driver._draft_heading()
        driver._click_point.assert_not_called()

    def test_frost_absence_uses_reviewed_task_pane_without_guessing_duplicate_controls(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver._width, driver._height, driver._draft_left = "frost", 1400, 1000, 1000
        driver._draft_geometry = (1400, 1000)
        driver._scan, driver._record = mock.Mock(), mock.Mock()
        driver._archive_scan = mock.Mock(return_value={})
        driver._tsv = tsv([["Agent", "Workspace"], ["Agent", "workspace"]], left_offsets={2: 2200})
        self.assertFalse(driver.draft_visible())
        driver._tsv = tsv([["Agent", "Workspace"], ["Agent", "workspace"], ["Continue", "draft"]],
                          left_offsets={2: 2200, 3: 2200})
        self.assertTrue(driver.draft_visible())
        driver._tsv = tsv([["Agent", "Workspace"], ["Agent", "workspace"], ["Agent", "workspace"]],
                          left_offsets={2: 2200, 3: 2300})
        with self.assertRaisesRegex(RuntimeError, "ambiguous"):
            driver.draft_visible()

    def test_frost_transient_toast_must_clear_before_negative_observation(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver._width, driver._height = "frost", 1400, 1000
        driver._draft_left, driver._draft_geometry = 1000, (1400, 1000)
        driver._record, driver._archive_scan = mock.Mock(), mock.Mock(return_value={})
        frames = [tsv([]), tsv([]),
                  tsv([["Agent", "workspace"]], left_offsets={1: 2200}),
                  tsv([["Agent", "workspace"]], left_offsets={1: 2200})]
        def scan(**_):
            driver._tsv = frames.pop(0)
        driver._scan = mock.Mock(side_effect=scan)
        self.assertFalse(driver.draft_visible())
        self.assertEqual(driver._scan.call_count, 4)
        driver._record.assert_called_once_with("draft_visibility_observed", visible=False)

    def test_frost_changed_or_unreviewed_window_geometry_cannot_prove_absence(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver._width, driver._height = "frost", 1400, 1000
        driver._scan, driver._record = mock.Mock(), mock.Mock()
        driver._archive_scan = mock.Mock(return_value={})
        driver._tsv = tsv([["Agent", "workspace"]])
        with self.assertRaisesRegex(RuntimeError, "review the current"):
            driver.draft_visible()
        driver._draft_left, driver._draft_geometry = 1000, (1399, 1000)
        with self.assertRaisesRegex(RuntimeError, "review the current"):
            driver.draft_visible()

    def test_unreadable_pixels_cannot_claim_draft_absence(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver._width, driver._height = "frost", 1400, 1000
        driver._draft_left, driver._draft_geometry = 0, (1400, 1000)
        driver._scan = mock.Mock()
        driver._record = mock.Mock()
        driver._archive_scan = mock.Mock(return_value={})
        driver._tsv = tsv([])
        with self.assertRaisesRegex(RuntimeError, "cannot establish draft absence"):
            driver.draft_visible(timeout=0)
        driver._tsv = tsv([["Agent", "workspace"]])
        self.assertFalse(driver.draft_visible())
        driver._tsv = tsv([["Agent", "workspace"], ["Continue", "draft"]])
        self.assertTrue(driver.draft_visible())
        driver._tsv = tsv([["New", "project", "task"]])
        self.assertTrue(driver.draft_visible())


    def test_reviewed_frost_crop_keeps_full_pane_and_rejects_geometry_drift(self):
        self.assertEqual(ui.reviewed_task_pane_bounds("frost", (1600, 1048), (1600, 1048), 1304),
                         (1300, 0, 1600, 1048))
        for app, geometry, left in [("ember", (1600, 1048), 1304),
                                    ("frost", (1600, 1000), 1304),
                                    ("frost", None, 1304), ("frost", (1600, 1048), None),
                                    ("frost", (1600, 1048), True), ("frost", (1600, 1048), 4),
                                    ("frost", (1600, 1048), 1600),
                                    ("frost", (1600, 1048), float("nan"))]:
            with self.subTest(app=app, geometry=geometry, left=left):
                with self.assertRaisesRegex(RuntimeError, "current Frost task pane"):
                    ui.reviewed_task_pane_bounds(app, (1600, 1048), geometry, left)

    def cropped_absence_driver(self, frames):
        driver = object.__new__(ui.RustCreationUI)
        driver.app, driver._width, driver._height = "frost", 1600, 1048
        driver._draft_left, driver._draft_geometry = 1304, (1600, 1048)
        driver._record, driver._archive_scan = mock.Mock(), mock.Mock(return_value={})
        def scan(**kwargs):
            self.assertTrue(kwargs["task_pane"])
            driver._tsv = ui.window_aligned_ocr(frames.pop(0), (1300, 0))
        driver._scan = mock.Mock(side_effect=scan)
        return driver

    def test_cropped_absence_requires_both_positive_modes(self):
        header = tsv([["Agent", "workspace"]], left_offsets={1: 14})
        driver = self.cropped_absence_driver([header, header])
        self.assertFalse(driver.draft_visible())
        self.assertEqual([call.kwargs["psm"] for call in driver._scan.call_args_list], [11, 6])
        boxes = ui.phrase_boxes(driver._tsv, "Agent workspace")
        self.assertEqual(boxes[0][0], 1307)
        for frames in ([tsv([]), tsv([])], [header, tsv([])]):
            with self.subTest(frames=frames):
                driver = self.cropped_absence_driver(list(frames))
                with self.assertRaisesRegex(RuntimeError, "cannot establish draft absence"):
                    driver.draft_visible(timeout=0)

    def test_cropped_duplicate_workspace_or_draft_still_fails_closed(self):
        for words in [[["Agent", "workspace"], ["Agent", "workspace"]],
                      [["New", "project", "task"], ["New", "project", "task"]],
                      [["Continue", "draft"], ["Continue", "draft"]]]:
            with self.subTest(words=words):
                driver = self.cropped_absence_driver([tsv(words)])
                with self.assertRaisesRegex(RuntimeError, "ambiguous"):
                    driver.draft_visible()

    def test_cropped_exposed_draft_or_continue_never_reports_absence(self):
        for heading in [["New", "project", "task"], ["Continue", "draft"]]:
            with self.subTest(heading=heading):
                driver = self.cropped_absence_driver([tsv([["Agent", "workspace"], heading])])
                self.assertTrue(driver.draft_visible())
                driver._record.assert_called_once()
                self.assertTrue(driver._record.call_args.kwargs["visible"])

    def test_crop_evidence_records_origin_and_window_coordinates(self):
        driver = object.__new__(ui.RustCreationUI)
        driver.directory, driver.actions, driver.screenshots = self.root, [], {}
        driver._ocr_crop = (1300, 0, 1600, 1048)
        (self.root / "current.png").write_bytes(b"owned complete window screenshot")
        aligned = ui.window_aligned_ocr(tsv([["Agent", "workspace"]]), (1300, 0))
        (self.root / "current.tsv").write_text(aligned)
        result = driver._archive_scan("draft-absent")
        self.assertEqual(result["ocr"]["crop_origin"], [1300, 0])
        self.assertEqual(result["ocr"]["crop_bounds"], [1300, 0, 1600, 1048])
        self.assertEqual(result["ocr"]["coordinate_space"], "window")
        self.assertEqual(Path(result["ocr"]["path"]).read_text(), aligned)


if __name__ == "__main__":
    unittest.main()
