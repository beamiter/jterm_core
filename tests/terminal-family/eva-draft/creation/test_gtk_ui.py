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


def fixture_session(root, app="anvil", *, integration="export EVA_UNIT_RC_MARKER='private startup loaded'\n", exit_code=0):
    """A real subprocess exporter used only by unit tests, never a product binary."""
    env = fixture_environment(root)
    configuration = root / "config" / app
    configuration.mkdir(mode=0o700)
    (configuration / "config.toml").write_text('shell = "/bin/sh"\n[remote]\nshell = "retained"\n')
    (root / "bin").mkdir(mode=0o700)
    binary = root / "bin" / app
    binary.write_text(f"#!{sys.executable}\nimport sys\n"
                      "assert sys.argv[1:] == ['--shell-integration', 'bash']\n"
                      f"sys.stdout.write({integration!r})\nraise SystemExit({exit_code})\n")
    binary.chmod(0o700)
    session = SimpleNamespace(env=env, host_processes={}, shell_programs={},
                              binaries={app: binary}, binary_hashes={app: gtk.digest(binary)})

    def command(*argv, check=True, timeout=5):
        return subprocess.run(argv, env=session.env, capture_output=True, text=True,
                              check=check, timeout=timeout)

    session.command = command
    return session


def node(name="Create task", *, pid=123, text=None):
    return {"pid": pid, "name": name, "role": "push button", "showing": True, "sensitive": True,
            "coordinate_space": "window", "window_title": "New project task", "text": text, "bounds": {"x": 100, "y": 200, "width": 80, "height": 30}}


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
            session = fixture_session(root)
            env = session.env
            app = root / "config/anvil"
            env.update(NO_AT_BRIDGE="1", BASH_ENV="/outside/rc", DISPLAY=":0",
                       DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/1/bus")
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

    def test_two_gtk_products_keep_distinct_exported_bootstraps(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            session = fixture_session(root, "forge")
            other = root / "bin/anvil"
            other.write_bytes(session.binaries["forge"].read_bytes())
            other.chmod(0o700)
            session.binaries["anvil"] = other
            session.binary_hashes["anvil"] = gtk.digest(other)
            config = root / "config/anvil"
            config.mkdir()
            (config / "config.toml").write_text('shell = "/bin/sh"\n')
            first = gtk.configure_session(session, "anvil")
            second = gtk.configure_session(session, "forge")
            first_script = Path(first["shell_integration"]["path"])
            second_script = Path(second["shell_integration"]["path"])
            self.assertNotEqual(first_script.parent, second_script.parent)
            self.assertEqual(first_script.read_bytes(), second_script.read_bytes())
            self.assertEqual(gtk.digest(first_script), first["shell_integration"]["sha256"])
            self.assertEqual(gtk.digest(second_script), second["shell_integration"]["sha256"])

    def test_private_bash_loads_the_successfully_exported_integration(self):
        for app in ("anvil", "forge"):
            with self.subTest(app=app), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                session = fixture_session(root, app)
                receipt = gtk.configure_session(session, app)
                startup = root / "user/.bashrc"
                self.assertTrue(startup.is_file(), "the real private Bash requires its startup integration")
                loaded = session.command("/bin/bash", "--noprofile", "-ic", 'printf "%s" "$EVA_UNIT_RC_MARKER"')
                self.assertEqual(loaded.stdout.splitlines()[-1], "private startup loaded")
                exported = Path(receipt["shell_integration"]["path"])
                self.assertEqual(exported.read_text(), "export EVA_UNIT_RC_MARKER='private startup loaded'\n")
                self.assertEqual(receipt["shell_integration"]["sha256"], gtk.digest(exported))
                self.assertEqual(receipt["shell_integration"]["binary_sha256"], session.binary_hashes[app])
                self.assertEqual(startup.stat().st_mode & 0o777, 0o600)
                export_receipt = json.loads((exported.parent / "export-receipt.json").read_text())
                self.assertEqual(export_receipt["export"]["exit_code"], 0)
                self.assertEqual(export_receipt["syntax_check"]["exit_code"], 0)

    def test_failed_empty_or_invalid_export_never_installs_bash_startup(self):
        for integration, exit_code in (("echo unit fixture\n", 19), ("", 0), ("if (\n", 0)):
            with self.subTest(integration=integration, exit_code=exit_code), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                session = fixture_session(root, integration=integration, exit_code=exit_code)
                with self.assertRaisesRegex(RuntimeError, "shell integration"):
                    gtk.configure_session(session, "anvil")
                self.assertFalse((root / "user/.bashrc").exists())

    def test_private_environment_rejects_foreign_home_bus_and_shared_runtime(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            env = fixture_environment(root)
            self.assertEqual(gtk.private_environment(env, display=True), root)
            with self.assertRaisesRegex(RuntimeError, "HOME is outside"):
                gtk.private_environment(dict(env, HOME="/tmp"), display=True)
            with self.assertRaisesRegex(RuntimeError, "DBus socket is outside"):
                gtk.private_environment(dict(env, DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/1/bus"), display=True)
            with self.assertRaisesRegex(RuntimeError, "path-based DBus"):
                gtk.private_environment(dict(env, DBUS_SESSION_BUS_ADDRESS="unix:abstract=/private-looking"), display=True)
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
    def test_source_status_matches_visible_app_layout_and_keeps_its_exact_scope(self):
        for app in ("anvil", "forge"):
            with self.subTest(app=app):
                ui = object.__new__(gtk.GtkCreationUI)
                ui.app, ui.pid = app, 123
                legacy_exit = node("exit:7")
                legacy_exit.update(role="label", showing=False)
                developer_status = node("Failed")
                developer_status.update(role="label", showing=True)

                def probe(query):
                    visible = [control for control in (legacy_exit, developer_status)
                               if control["showing"] and control["name"] == query["name"]
                               and query.get("role") in (None, control["role"])]
                    return {"pid": 123, "application_found": True, "nodes": visible}

                def one_probe(description, check, **_):
                    value = check()
                    if not value:
                        raise TimeoutError(description)
                    return value

                ui._probe_state = Mock(side_effect=probe)
                with patch.object(gtk, "wait_for", one_probe):
                    observation = ui._source_failure_status()
                self.assertEqual(observation["label"], "Failed")
                self.assertIsNone(observation["observed_exit_code"])
                self.assertEqual(ui._probe_state.call_args.args[0]["role"], "label")

    def test_source_input_targets_the_focused_shared_text_view(self):
        # The default GTK backend is a TextView, not an AT-SPI terminal role.
        # Stop immediately before keyboard input; no shell facts are fabricated.
        class BeforeKeyboard(Exception):
            pass

        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for name in ("bin", "repository", "profile", "ui"):
                (root / name).mkdir()
            ui = object.__new__(gtk.GtkCreationUI)
            ui.root, ui.directory, ui.pid, ui.instance, ui.source = root, root / "ui", 123, "original", None
            ui.session = SimpleNamespace(focus=Mock())
            screen = node("Shared terminal screen")
            screen.update(role="text", focused=True)

            def probe(query):
                matches = (query.get("name") in (None, screen["name"])
                           and query.get("role") in (None, screen["role"])
                           and (not query.get("focused") or screen["focused"]))
                return {"pid": 123, "application_found": True, "nodes": [screen] if matches else []}

            def one_probe(description, check, **_):
                value = check()
                if not value:
                    raise TimeoutError(description)
                return value

            ui._probe_state = Mock(side_effect=probe)
            ui._type = Mock(side_effect=BeforeKeyboard)
            with patch.object(gtk, "wait_for", one_probe), self.assertRaises(BeforeKeyboard):
                ui.run_failed_command(root / "repository")
            query = ui._probe_state.call_args.args[0]
            self.assertEqual(query["name"], "Shared terminal screen")
            self.assertTrue(query["focused"])
            self.assertIsNone(query["role"])
            self.assertIn(str(root / "repository"), ui._type.call_args.args[0])

    def test_optional_sibling_selector_preserves_legacy_queries(self):
        ui = object.__new__(gtk.GtkCreationUI)
        ui._probe = Mock(return_value=node("Start Codex"))
        ui._visible("Start Codex", role="push button")
        self.assertNotIn("sibling_label", ui._probe.call_args.args[0])
        ui._visible("Start Codex", role="push button", sibling_label="Ready to start")
        self.assertEqual(ui._probe.call_args.args[0]["sibling_label"], "Ready to start")

    def test_native_activation_worker_revalidates_same_sibling_scope(self):
        ui = object.__new__(gtk.GtkCreationUI)
        ui.pid, ui.actions = 123, []
        ui._assert_live = Mock()
        ui._control_window = Mock(return_value="11")
        ui._record = Mock()
        ui.session = SimpleNamespace(launch=Mock(return_value=SimpleNamespace(pid=456)))
        target = node("Start Codex")
        target["sibling_label"] = "Ready to start"
        ui._click(target, label="start")
        argv = ui.session.launch.call_args.args[1]
        self.assertEqual(argv[-2], "123")
        query = json.loads(argv[-1])
        self.assertTrue(query["request_activate"])
        self.assertEqual(query["sibling_label"], "Ready to start")
        self.assertEqual(query["name"], target["name"])
        self.assertEqual(query["window_title"], target["window_title"])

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
        with self.assertRaisesRegex(RuntimeError, "window allocation"):
            gtk.click_point(unallocated)

    def test_client_crop_uses_absolute_root_geometry_and_rejects_ambiguous_data(self):
        text = """xwininfo: Window id: 0x456 "anvil"
  Absolute upper-left X: 40
  Absolute upper-left Y: 25
  Relative upper-left X: 999
  Relative upper-left Y: 888
  Width: 1400
  Height: 1000
"""
        self.assertEqual(gtk.client_geometry(text), {"x": 40, "y": 25, "width": 1400, "height": 1000})
        with self.assertRaisesRegex(RuntimeError, "ambiguous"):
            gtk.client_geometry(text + "  Width: 10\n")
        with self.assertRaisesRegex(RuntimeError, "visible area"):
            gtk.client_geometry(text.replace("Width: 1400", "Width: 0"))

    def test_control_window_matches_the_accessible_parent_title_and_actual_x11_pid(self):
        ui = object.__new__(gtk.GtkCreationUI)
        ui.pid = 123
        names = {"11": "Forge", "12": "New project task"}
        def command(*args, **kwargs):
            operation = args[1]
            if operation == "search":
                return SimpleNamespace(returncode=0, stdout="11\n12\n")
            if operation == "getwindowpid":
                return SimpleNamespace(returncode=0, stdout="123\n")
            return SimpleNamespace(returncode=0, stdout=names[args[2]] + "\n")
        ui.session = SimpleNamespace(command=command)
        self.assertEqual(ui._control_window(node()), "12")
        names["11"] = names["12"]
        with self.assertRaisesRegex(RuntimeError, "ambiguous"):
            ui._control_window(node())
        wrong_space = node()
        wrong_space["coordinate_space"] = "screen"
        with self.assertRaisesRegex(RuntimeError, "window-relative"):
            gtk.click_point(wrong_space)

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

            def launch(name, argv):
                self.assertEqual(argv[:4], [gtk.SYSTEM_PYTHON, str(Path(gtk.__file__).resolve()), "--probe", "123"])
                request = json.loads(argv[4])
                self.assertEqual(request, {"name": "Create task", "role": "push button",
                                          "window_title": "New project task", "request_activate": True})
                events.append("click")
                return SimpleNamespace(pid=789)

            ui._visible = visible
            ui._assert_live = Mock()
            ui._control_window = Mock(return_value="456")
            ui._focus_node = Mock()
            ui.screenshot = Mock(side_effect=AssertionError("no screenshot while Save is held"))
            ui.session = SimpleNamespace(launch=launch)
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
            session = fixture_session(root, "forge")
            configured = gtk.configure_session(session, "forge")
            session.env.update(DISPLAY=":192", DBUS_SESSION_BUS_ADDRESS=f"unix:path={root}/dbus-fixture",
                               AT_SPI_BUS_ADDRESS=f"unix:path={root}/atspi-fixture")
            session.window_pids, session.windows = {"forge-reopened": 321}, {"forge-reopened": "987"}
            session.host_processes = {"forge-reopened": SimpleNamespace(pid=999)}
            with patch.object(gtk.GtkCreationUI, "_assert_live") as live:
                ui = gtk.GtkCreationUI(session, "forge", instance="forge-reopened")
            self.assertEqual(ui.pid, 321)
            self.assertEqual(ui.window, "987")
            live.assert_called_once()
            self.assertEqual(ui.actions[0]["pid"], 321)
            exported = ui.directory / "shell-bootstrap/shell-integration.bash"
            self.assertEqual(gtk.digest(exported), configured["shell_integration"]["sha256"])
            archived_receipt = json.loads((ui.directory / "ui-actions.json").read_text())["shell_bootstrap"]
            self.assertEqual(gtk.digest(ui.directory / archived_receipt["path"]), archived_receipt["sha256"])
            self.assertEqual((ui.directory / "shell-bootstrap/bashrc").read_bytes(),
                             (root / "user/.bashrc").read_bytes())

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
