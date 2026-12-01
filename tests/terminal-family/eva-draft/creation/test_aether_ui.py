"""Aether fixture guards only; no WebKit or product execution is claimed."""
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock

import aether_ui as ui


class AetherFixtureGuards(unittest.TestCase):
    def session(self, root):
        env = {"XDG_RUNTIME_DIR": str(root), "JSH_REAL_HOME": "/outside",
               "JSH_EXECUTION_JOURNAL_PATH": "/outside/journal", "JSH_AI_ENABLED": "true"}
        for key, name in (("HOME", "user"), ("XDG_CONFIG_HOME", "config"), ("XDG_CACHE_HOME", "cache"),
                          ("XDG_DATA_HOME", "data"), ("XDG_STATE_HOME", "state")):
            (root / name).mkdir()
            env[key] = str(root / name)
        (root / "bin").mkdir()
        shell = root / "bin/jsh"
        shell.write_text("private fixture shell identity")
        (root / "config/aether").mkdir()
        (root / "config/aether/config.toml").write_text('shell = "/bin/sh"\n')
        return SimpleNamespace(env=env, host_processes={}, binaries={"jsh": shell})

    def test_private_jsh_fixture_clears_external_startup_journal_and_provider_overrides(self):
        inherited = dict(os.environ)
        with tempfile.TemporaryDirectory() as temporary:
            session = self.session(Path(temporary))
            receipt = ui.configure_session(session, "aether")
            self.assertFalse(any(key.startswith("JSH_") for key in session.env))
            self.assertEqual(session.env["SHELL"], str(session.binaries["jsh"]))
            self.assertEqual(receipt["shell_sha256"], ui.digest(session.binaries["jsh"]))
        self.assertEqual(dict(os.environ), inherited)

    def test_external_shell_cannot_be_labeled_as_the_private_copy(self):
        with tempfile.TemporaryDirectory() as temporary:
            session = self.session(Path(temporary))
            session.binaries["jsh"] = Path("/bin/sh")
            with self.assertRaisesRegex(RuntimeError, "private binary copy"):
                ui.configure_session(session, "aether")

    def test_aether_command_sequence_is_independent_of_context_revision(self):
        host = "aether-12345678-1234-4234-8234-123456789abc"
        fact = {"boot_id": "boot", "host_id": host, "host_incarnation": 1,
                "task_id": host + "-pane-3", "project_id": None, "revision": 8,
                "status": "failed", "observed_at_ms": 1001}
        document = {"schema": 1, "results": [fact]}
        self.assertEqual(ui.fresh_failed_fact(document, set(), 1000), fact)
        self.assertIsNone(ui.fresh_failed_fact(document, {ui.fact_key(fact)}, 1000))

    def test_busy_draft_stays_present_and_missing_dom_is_not_proof_of_absence(self):
        driver = object.__new__(ui.AetherCreationUI)
        driver._assert_live = Mock()
        driver._record = Mock()
        driver.driver = SimpleNamespace(execute=Mock(return_value={
            "ready": True, "eva_draft": True, "save_disabled": True,
        }))
        self.assertTrue(driver.draft_visible())
        driver._record.assert_called_once()
        driver.driver.execute.return_value = {"ready": False, "eva_draft": None, "save_disabled": None}
        with self.assertRaisesRegex(RuntimeError, "DOM is unavailable"):
            driver.draft_visible()
        self.assertEqual(driver._record.call_count, 1)


if __name__ == "__main__":
    unittest.main()
