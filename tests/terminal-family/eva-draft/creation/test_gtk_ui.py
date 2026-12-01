#!/usr/bin/env python3
"""Pure driver guards and ordering tests; these do not certify any native GUI."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch


SOURCE = Path(__file__).with_name("gtk_ui.py")
SPEC = importlib.util.spec_from_file_location("eva_creation_gtk_ui", SOURCE)
gtk = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(gtk)


def fixture_environment(root):
    env = dict(os.environ, XDG_RUNTIME_DIR=str(root))
    for key, name in (("HOME", "user"), ("XDG_CONFIG_HOME", "config"), ("XDG_CACHE_HOME", "cache"),
                      ("XDG_DATA_HOME", "data"), ("XDG_STATE_HOME", "state")):
        path = root / name
        path.mkdir(mode=0o700)
        env[key] = str(path)
    env.update(DISPLAY=":192", DBUS_SESSION_BUS_ADDRESS=f"unix:path={root}/dbus-fixture,guid=fixture",
               AT_SPI_BUS_ADDRESS=f"unix:path={root}/atspi-fixture", GTK_A11Y="atspi")
    return env


def node(name="Create task", *, pid=123, text=None):
    return {"pid": pid, "name": name, "role": "push button", "showing": True, "sensitive": True,
            "text": text, "bounds": {"x": 100, "y": 200, "width": 80, "height": 30}}


def result(**values):
    host = "anvil-12345678-1234-4234-9234-123456789abc"
    row = {"boot_id": "boot-one", "host_id": host, "host_incarnation": 1,
           "task_id": f"gtk-shell:{host}:pane-one:1", "project_id": None, "revision": 1,
           "status": "failed", "observed_at_ms": 1001}
    row.update(values)
    return row


class PrivateSessionTests(unittest.TestCase):
    def test_fixture_config_preserves_table_values_and_clears_inherited_desktop(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            env = fixture_environment(root)
            app = root / "config/anvil"
            app.mkdir(mode=0o700)
            (app / "config.toml").write_text('shell = "/bin/sh"\n[remote]\nshell = "retained"\n')
            env.update(NO_AT_BRIDGE="1", BASH_ENV="/outside/rc", DISPLAY=":0",
                       DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/1/bus")
            session = SimpleNamespace(env=env, host_processes={}, shell_programs={})
            receipt = gtk.configure_session(session, "anvil")
            config = gtk.tomllib.loads((app / "config.toml").read_text())
            self.assertEqual(config["shell"], "/bin/bash")
            self.assertTrue(config["agent_tasks_enabled"])
            self.assertTrue(config["ai_enabled"])
            self.assertTrue(config["ai_share_command_context"])
            self.assertEqual(config["terminal_mode"], "block")
            self.assertEqual(config["remote"]["shell"], "retained")
            self.assertEqual(receipt["sha256"], gtk.digest(app / "config.toml"))
            for inherited in ("DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "AT_SPI_BUS_ADDRESS", "BASH_ENV", "NO_AT_BRIDGE"):
                self.assertNotIn(inherited, env)
            self.assertEqual(env["GTK_A11Y"], "atspi")

    def test_private_environment_rejects_foreign_home_bus_and_shared_runtime(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            env = fixture_environment(root)
            self.assertEqual(gtk.private_environment(env, display=True), root)
            with self.assertRaisesRegex(RuntimeError, "HOME is outside"):
                gtk.private_environment(dict(env, HOME="/tmp"), display=True)
            with self.assertRaisesRegex(RuntimeError, "DBus socket is outside"):
                gtk.private_environment(dict(env, DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/1/bus"), display=True)
            root.chmod(0o755)
            try:
                with self.assertRaisesRegex(RuntimeError, "0700 runtime"):
                    gtk.private_environment(env)
            finally:
                root.chmod(0o700)

    def test_worker_actual_subprocess_rejects_foreign_target_before_gi_or_input(self):
        # A real process with no private runtime cannot become a probe target,
        # even when caller supplies otherwise private directories. No GI, Xvfb
        # or Unix socket is required to exercise this guard.
        with tempfile.TemporaryDirectory() as temporary:
            env = fixture_environment(Path(temporary))
            completed = subprocess.run([sys.executable, str(SOURCE), "--probe", str(os.getpid()),
                                        json.dumps({"name": "Eva"})], env=env, capture_output=True,
                                       text=True, timeout=5)
            self.assertNotEqual(completed.returncode, 0)
            self.assertIn("AT-SPI target is outside private runtime", completed.stderr)
            self.assertNotIn("No module named 'gi'", completed.stderr)
            self.assertEqual(completed.stdout, "")


class SourceFactTests(unittest.TestCase):
    def test_only_new_actual_app_shell_failure_is_selected(self):
        fresh = result()
        stale = result(task_id=f"gtk-shell:{fresh['host_id']}:pane:2", revision=2, observed_at_ms=950)
        running = result(status="running")
        foreign = result(host_id="forge-12345678-1234-4234-9234-123456789abc")
        unrelated = result(task_id="an-unrelated-agent-task")
        indexed = {"schema": 1, "results": [stale, running, foreign, unrelated, fresh]}
        chosen = gtk.fresh_failed_fact(indexed, "anvil", set(), 1000)
        self.assertEqual(chosen, fresh)
        self.assertIsNot(chosen, fresh)

    def test_existing_failure_must_not_be_reused_after_gui_restart(self):
        old = result()
        self.assertIsNone(gtk.fresh_failed_fact({"schema": 1, "results": [old]}, "anvil",
                                              {gtk.fact_key(old)}, 1000))

    def test_ambiguous_new_failures_and_unknown_schema_fail_closed(self):
        one = result()
        two = result(task_id=f"gtk-shell:{one['host_id']}:another-pane:1")
        with self.assertRaisesRegex(RuntimeError, "more than one"):
            gtk.fresh_failed_fact({"schema": 1, "results": [one, two]}, "anvil", set(), 1000)
        with self.assertRaisesRegex(RuntimeError, "unexpected coordinator"):
            gtk.fresh_failed_fact({"schema": 2, "results": [one]}, "anvil", set(), 1000)

    def test_source_index_is_read_only_and_snapshot_preserves_observed_fact(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            profile, output = root / "profile", root / "output"
            profile.mkdir()
            output.mkdir()
            original = json.dumps({"schema": 1, "companion_id": "fixture", "results": [result()]}) + "\n"
            (profile / "dialogue-index.json").write_text(original)
            ui = object.__new__(gtk.GtkCreationUI)
            ui.app, ui.directory = "anvil", output
            ui.source = {"profile": profile, "before": set(), "started_at_ms": 1000}
            ui._record = Mock()
            self.assertEqual(ui.wait_failed_fact(profile), result())
            self.assertEqual((profile / "dialogue-index.json").read_text(), original)
            snapshot = json.loads((output / "observed-dialogue-index.json").read_text())
            self.assertEqual(snapshot["results"], [result()])
            self.assertEqual(ui._record.call_args.kwargs["fact"], result())


class ControlTests(unittest.TestCase):
    def test_ambiguous_foreign_hidden_disabled_and_unallocated_controls_are_rejected(self):
        self.assertEqual(gtk.unique_node([node()], 123), node())
        with self.assertRaisesRegex(RuntimeError, "ambiguous"):
            gtk.unique_node([node(), node()], 123)
        with self.assertRaisesRegex(RuntimeError, "foreign or hidden"):
            gtk.unique_node([node(pid=124)], 123)
        hidden = node()
        hidden["showing"] = False
        with self.assertRaisesRegex(RuntimeError, "foreign or hidden"):
            gtk.unique_node([hidden], 123)
        disabled = node()
        disabled["sensitive"] = False
        with self.assertRaisesRegex(RuntimeError, "not enabled"):
            gtk.click_point(disabled)
        unallocated = node()
        unallocated["bounds"]["width"] = 0
        with self.assertRaisesRegex(RuntimeError, "screen allocation"):
            gtk.click_point(unallocated)

    def test_save_is_single_native_click_with_no_post_click_query_or_success_claim(self):
        with tempfile.TemporaryDirectory() as temporary:
            ui = object.__new__(gtk.GtkCreationUI)
            ui.directory, ui.app, ui.instance, ui.pid, ui.window = Path(temporary), "anvil", "restart-1", 123, "456"
            ui.actions, ui.screenshots, ui.reviewed, ui.saved = [], {}, "observed-operation", False
            events = []

            def visible(*args, **kwargs):
                self.assertNotIn("click", events, "the Save call must not query a potentially blocked main thread")
                events.append("probe")
                return node()

            def command(*args):
                self.assertEqual(args, ("xdotool", "mousemove", "140", "215", "click", "1"))
                events.append("click")

            ui._visible = visible
            ui._assert_live = Mock()
            ui.screenshot = Mock(side_effect=AssertionError("no screenshot while Save is held"))
            ui.session = SimpleNamespace(command=command)
            receipt = ui.save()
            self.assertEqual(events, ["probe", "click"])
            self.assertIs(receipt["persistence_confirmed"], False)
            self.assertEqual(receipt["operation_id"], "observed-operation")
            self.assertEqual(receipt["pid"], 123)
            self.assertEqual(ui.evidence()["sha256"], gtk.digest(ui.directory / "ui-actions.json"))
            with self.assertRaisesRegex(RuntimeError, "single Save"):
                ui.save()
            self.assertEqual(events, ["probe", "click"])

    def test_review_rejects_changed_handoff_without_typing_or_clicking_save(self):
        with tempfile.TemporaryDirectory() as temporary:
            ui = object.__new__(gtk.GtkCreationUI)
            ui.root = Path(temporary)
            controls = {"Task title": node(text="actual title"), "Task goal": node(text="actual goal")}
            ui._visible = lambda name, **_: controls[name]
            ui._click = Mock()
            handoff = {"operation_id": "operation-one", "title": "actual title", "goal": "different goal"}
            with self.assertRaisesRegex(RuntimeError, "exact observed Eva handoff"):
                ui.review_draft(handoff, ui.root)
            ui._click.assert_not_called()

    def test_constructor_binds_reopened_window_pid_instead_of_launcher_pid(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            session = SimpleNamespace(env=fixture_environment(root), _gtk_creation_prepared="forge",
                                      window_pids={"forge-reopened": 321}, windows={"forge-reopened": "987"},
                                      host_processes={"forge-reopened": SimpleNamespace(pid=999)})
            with patch.object(gtk.GtkCreationUI, "_assert_live") as live:
                ui = gtk.GtkCreationUI(session, "forge", instance="forge-reopened")
            self.assertEqual(ui.pid, 321)
            self.assertEqual(ui.window, "987")
            live.assert_called_once()
            self.assertEqual(ui.actions[0]["pid"], 321)

    def test_absent_draft_requires_registered_gui_accessibility_application(self):
        ui = object.__new__(gtk.GtkCreationUI)
        ui.pid = 123
        ui._assert_live = Mock()
        ui._record = Mock()
        ui._probe_state = Mock(side_effect=[
            {"pid": 123, "application_found": False, "nodes": []},
            {"pid": 123, "application_found": True, "nodes": []},
        ])
        with patch.object(gtk.time, "sleep"):
            self.assertFalse(ui.draft_visible())
        self.assertEqual(ui._probe_state.call_count, 2)
        ui._record.assert_called_once_with("draft_visibility_observed", visible=False, application_found=True)


if __name__ == "__main__":
    unittest.main()
