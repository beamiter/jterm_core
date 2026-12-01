#!/usr/bin/env python3
"""Regression checks for the native acceptance driver's invocation canary.

These execute the generated provider stub as a real subprocess with no inherited
environment. They do not claim GUI, coordinator, or workspace recovery evidence.
"""
import json
import hashlib
from pathlib import Path
import runpy
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock


NATIVE = runpy.run_path(str(Path(__file__).with_name("native.py")))


class ShellBuildReceiptTests(unittest.TestCase):
    def fixture(self, root, *, features=(), target="jsh"):
        binary = root / ("downloaded-" + target)
        binary.write_bytes(b"synthetic bytes for receipt validation only")
        raw = root / (target + "-build.jsonl")
        executable = f"/builder/{target}/target/debug/{target}"
        messages = [{"reason": "compiler-artifact", "package_id": f"path+file:///builder/{target}#{target}@0.2.0",
                     "target": {"name": target, "kind": ["bin"]}, "features": list(features),
                     "profile": {"test": False}, "executable": executable},
                    {"reason": "build-finished", "success": True}]
        raw.write_text("\n".join(json.dumps(row) for row in messages) + "\n")
        identity = {"schema": "eva-auxiliary-build/v1", "source": {"commit": "a" * 40},
                    "cargo_sha256": hashlib.sha256(raw.read_bytes()).hexdigest(),
                    "executable": executable,
                    "executable_sha256": hashlib.sha256(binary.read_bytes()).hexdigest()}
        raw.with_suffix(".identity.json").write_text(json.dumps(identity))
        output = root / "evidence"
        output.mkdir()
        return raw, binary, output

    def test_downloaded_binary_is_bound_across_different_runner_paths(self):
        with tempfile.TemporaryDirectory() as directory:
            raw, binary, output = self.fixture(Path(directory))
            receipt = NATIVE["shell_build_receipt"](raw, binary, output)
            self.assertEqual(receipt["executable_sha256"], hashlib.sha256(binary.read_bytes()).hexdigest())
            self.assertEqual((output / receipt["path"]).read_bytes(), raw.read_bytes())
            self.assertEqual((output / receipt["identity_artifact"]["path"]).read_bytes(),
                             raw.with_suffix(".identity.json").read_bytes())
            binary.write_bytes(b"different downloaded executable")
            with self.assertRaisesRegex(RuntimeError, "differs from its original build"):
                NATIVE["shell_build_receipt"](raw, binary, output)

    def test_ai_feature_and_unbound_cargo_identity_cannot_pass(self):
        for case in ("ai", "cargo-tamper", "foreign-executable"):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as directory:
                raw, binary, output = self.fixture(Path(directory), features=["ai"] if case == "ai" else [])
                if case == "cargo-tamper":
                    raw.write_text(raw.read_text() + '{"reason":"build-finished","success":false}\n')
                if case == "foreign-executable":
                    path = raw.with_suffix(".identity.json")
                    identity = json.loads(path.read_text())
                    identity["executable"] = "/builder/another-jsh"
                    path.write_text(json.dumps(identity))
                with self.assertRaises(RuntimeError):
                    NATIVE["shell_build_receipt"](raw, binary, output)

    def test_jwm_requires_real_transitive_feature_closure_and_cross_runner_hashes(self):
        with tempfile.TemporaryDirectory() as directory:
            raw, binary, output = self.fixture(Path(directory), target="jwm",
                                               features=["backend-x11rb", "x11-backends"])
            receipt = NATIVE["wm_build_receipt"](raw, binary, output)
            self.assertEqual(receipt["target"], "jwm")
            self.assertEqual(receipt["features"], ["backend-x11rb", "x11-backends"])
            self.assertEqual((output / receipt["path"]).read_bytes(), raw.read_bytes())
            self.assertEqual(receipt["executable_sha256"], NATIVE["digest"](binary))
            binary.write_bytes(b"foreign window manager")
            with self.assertRaisesRegex(RuntimeError, "Downloaded jwm differs"):
                NATIVE["wm_build_receipt"](raw, binary, output)

    def test_jwm_wrong_feature_set_or_nonproduction_cargo_artifact_fails(self):
        for case in ("explicit-only", "defaults", "test", "duplicate", "failed"):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as directory:
                raw, binary, output = self.fixture(Path(directory), target="jwm",
                                                   features=["backend-x11rb", "x11-backends"])
                rows = [json.loads(line) for line in raw.read_text().splitlines()]
                if case == "explicit-only":
                    rows[0]["features"] = ["backend-x11rb"]
                elif case == "defaults":
                    rows[0]["features"].append("default")
                elif case == "test":
                    rows[0]["profile"]["test"] = True
                elif case == "duplicate":
                    rows.insert(1, rows[0].copy())
                else:
                    rows[-1]["success"] = False
                raw.write_text("\n".join(map(json.dumps, rows)) + "\n")
                path = raw.with_suffix(".identity.json")
                identity = json.loads(path.read_text())
                identity["cargo_sha256"] = NATIVE["digest"](raw)
                path.write_text(json.dumps(identity))
                with self.assertRaises(RuntimeError):
                    NATIVE["wm_build_receipt"](raw, binary, output)


class PrivateWindowManagerTests(unittest.TestCase):
    def test_private_generated_config_disables_only_wm_eva_before_process_launch(self):
        with tempfile.TemporaryDirectory(prefix="unit-wm-config-") as directory:
            root = Path(directory)
            config = root / "config/jwm/config_x11.toml"
            config.parent.mkdir(parents=True)
            config.write_text('[behavior]\neva_companion_enabled = true\ncompositor = true\n'
                              '[desktop_shell]\nenabled = false\n[status_bar]\nshow_bar = false\nname = "/bin/false"\n')
            def edit(text, section, key, value):
                self.assertEqual((section, key, value), ("behavior", "eva_companion_enabled", "false"))
                return text.replace("eva_companion_enabled = true", "eva_companion_enabled = false")
            class Base:
                def launch(self, name, argv, **kwargs):
                    self.launched = (name, argv, config.read_text())
                    return "unit-process"
            session = NATIVE["private_session_type"](Base, edit)()
            session.root = root
            self.assertEqual(session.launch("jwm", ["unit-jwm", "--backend", "x11rb"]), "unit-process")
            self.assertIn("eva_companion_enabled = false", session.launched[2])
            self.assertIn("compositor = true", session.launched[2])
            self.assertEqual(session.wm_process, "unit-process")
            self.assertEqual(config.stat().st_mode & 0o777, 0o600)
            config.write_text(config.read_text().replace("compositor = true", "compositor = false"))
            with mock.patch.object(Base, "launch") as launch:
                with self.assertRaisesRegex(RuntimeError, "without Eva or desktop helpers"):
                    session.launch("jwm", ["unit-jwm"])
                launch.assert_not_called()


class ProviderCanaryTests(unittest.TestCase):
    def test_fixture_cannot_fall_back_to_inherited_desktop_or_shell_paths(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "bin").mkdir()
            inherited = {"DISPLAY": ":4242", "WAYLAND_DISPLAY": "foreign-wayland", "XAUTHORITY": "/foreign/auth",
                         "DBUS_SESSION_BUS_ADDRESS": "unix:path=/foreign/bus", "DBUS_SYSTEM_BUS_ADDRESS": "foreign",
                         "AT_SPI_BUS_ADDRESS": "foreign", "JSH_REAL_HOME": "/foreign/home",
                         "JSH_EXECUTION_JOURNAL_PATH": "/foreign/journal", "JSH_AI_ENABLED": "true",
                         "JWM_COMPANION_OBSERVER": "1", "JWM_COMPANION_SCENE": "1",
                         "JWM_EVA_COMPANION": "1", "JWM_EVA_X11_LOSS": "1",
                         "OPENAI_API_KEY": "synthetic-not-a-key", "PATH": "/usr/bin:/bin"}
            session = SimpleNamespace(root=root, env=dict(inherited))
            def arrange(_):
                path = root / "provider"
                path.mkdir()
                return path
            NATIVE["configure_providers"](session, arrange)
            self.assertEqual(inherited["DISPLAY"], ":4242", "only the fixture environment may be changed")
            for key in set(inherited) - {"PATH"}:
                self.assertNotIn(key, session.env)
            self.assertEqual(session.env["EVA_COMPANION_FIXTURE_TRANSPORT"], "1")

    def test_clean_environment_provider_launch_is_recorded_once(self):
        with tempfile.TemporaryDirectory(prefix="eva-canary-test-") as directory:
            root = Path(directory)
            # Exercise source-literal escaping as well as environment isolation.
            receipt = root / "provider receipts '你'.jsonl"
            for name in ("claude", "codex", "kimi"):
                with self.subTest(provider=name):
                    canary = root / name
                    NATIVE["write_provider_canary"](canary, receipt)
                    process = subprocess.Popen(
                        [str(canary), "--session-id", "isolated-canary"],
                        cwd=root, env={}, stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE, text=True,
                    )
                    stdout, stderr = process.communicate(timeout=5)
                    self.assertEqual(process.returncode, 97, stderr)
                    self.assertEqual(stdout, "")
                    self.assertEqual(stderr, "")
                    rows = [json.loads(line) for line in receipt.read_text().splitlines()]
                    self.assertEqual(len(rows), 1)
                    self.assertEqual(rows[0]["provider"], name)
                    self.assertEqual(rows[0]["pid"], process.pid)
                    self.assertEqual(rows[0]["cwd"], str(root))
                    self.assertGreater(rows[0]["monotonic_ns"], 0)
                    receipt.unlink()

    def test_only_exact_version_probe_is_exempt(self):
        with tempfile.TemporaryDirectory(prefix="eva-canary-version-") as directory:
            root = Path(directory)
            receipt, canary = root / "starts.jsonl", root / "claude"
            NATIVE["write_provider_canary"](canary, receipt)
            probe = subprocess.run([str(canary), "--version"], cwd=root, env={},
                                   capture_output=True, text=True, timeout=5)
            self.assertEqual(probe.returncode, 0, probe.stderr)
            self.assertFalse(receipt.exists(), "a pure version probe is not a task start")
            for count, arguments in enumerate((
                ["--version", "--session-id", "isolated-canary"],
                ["--session-id", "isolated-canary", "--version"],
                [],
            ), 1):
                with self.subTest(arguments=arguments):
                    invocation = subprocess.run([str(canary), *arguments], cwd=root, env={},
                                                capture_output=True, text=True, timeout=5)
                    self.assertEqual(invocation.returncode, 97, invocation.stderr)
                    self.assertEqual(len(receipt.read_text().splitlines()), count)


if __name__ == "__main__":
    unittest.main()
