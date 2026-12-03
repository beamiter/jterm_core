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


    def approval_driver(self, ready=True):
        instance = object.__new__(ui.AetherCreationUI)
        instance._assert_live = Mock()
        instance._record = Mock()
        instance.driver = SimpleNamespace(execute=Mock(return_value=ready), command=Mock(), click=Mock())
        return instance

    def proposal_button(self):
        return {"selector":"#eva-attention-items article:nth-of-type(1) button:nth-of-type(1)",
                "text":"Apply suggestion", "article":"Exact fixture proposal Apply suggestion Decline",
                "identity":"reviewed-proposal", "element":{"element-6066-11e4-a52e-4f735466cecf":"native-node"}}

    def test_approval_uses_one_native_element_click_without_retry_helper(self):
        instance = self.approval_driver()
        instance._approve_once(self.proposal_button())
        instance.driver.command.assert_called_once_with("POST","/element/native-node/click",{})
        instance.driver.click.assert_not_called()
        with self.assertRaisesRegex(RuntimeError,"already attempted"):
            instance._approve_once(self.proposal_button())
        self.assertEqual(instance.driver.command.call_count,1)

    def test_uncertain_native_approval_failure_cannot_be_replayed(self):
        instance = self.approval_driver()
        instance.driver.command.side_effect = RuntimeError("uncertain native transport")
        with self.assertRaisesRegex(RuntimeError,"uncertain"):
            instance._approve_once(self.proposal_button())
        with self.assertRaisesRegex(RuntimeError,"already attempted"):
            instance._approve_once(self.proposal_button())
        self.assertEqual(instance.driver.command.call_count,1)

    def test_lost_visibility_or_invalid_element_sends_no_approval(self):
        instance = self.approval_driver(ready=False)
        with self.assertRaisesRegex(RuntimeError,"lost visible"):
            instance._approve_once(self.proposal_button())
        instance.driver.command.assert_not_called()
        button=self.proposal_button();button['element']={'wrong-reference':'native-node'}
        with self.assertRaisesRegex(RuntimeError,"exact native element"):
            instance._approve_once(button)
        instance.driver.command.assert_not_called()

    def test_closed_disclosure_is_opened_with_real_summary_input_before_observation(self):
        instance = self.approval_driver()
        instance._read=Mock(return_value=False)
        instance._click=Mock()
        button=self.proposal_button()
        instance.driver.execute.return_value=[button]
        observed=instance._attention_button('Apply suggestion')
        instance._click.assert_called_once_with('#eva-attention > summary','attention_opened')
        self.assertEqual(observed['element'],button['element'])
        instance.driver.command.assert_not_called()

    def test_changed_proposal_is_rejected_before_native_approval(self):
        instance=self.approval_driver()
        instance._read=Mock(return_value=True)
        instance.driver.execute.return_value=[self.proposal_button()]
        with self.assertRaisesRegex(RuntimeError,'proposal changed'):
            instance._attention_button('Apply suggestion',expected='a different reviewed proposal')
        instance.driver.command.assert_not_called()

    def test_repeated_attention_scroll_keeps_native_wheels_and_rechecks_the_button(self):
        instance = self.approval_driver()
        instance._read = Mock(return_value=True)
        instance.window = "owned-window"
        instance.session = SimpleNamespace(command=Mock())
        button = self.proposal_button()
        scroll = {"x": 1236, "y": 508, "direction": 5}
        instance.driver.execute.side_effect = [[], scroll, [], scroll, [button]]
        observed = instance._attention_button("Apply suggestion")
        self.assertEqual(observed["element"], button["element"])
        self.assertEqual(instance.session.command.call_count, 2)
        for call in instance.session.command.call_args_list:
            self.assertEqual(call.args, (
                "xdotool", "mousemove", "--window", "owned-window", "1236", "508",
                "click", "--repeat", "3", "--delay", "80", "5",
            ))
        self.assertEqual(instance.driver.execute.call_count, 5)
        instance.driver.command.assert_not_called()
        instance.driver.click.assert_not_called()


if __name__ == "__main__":
    unittest.main()
