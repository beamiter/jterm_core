#!/usr/bin/env python3
"""Regression checks for the native acceptance driver's invocation canary.

These execute the generated provider stub as a real subprocess with no inherited
environment. They do not claim GUI, coordinator, or workspace recovery evidence.
"""
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest


NATIVE = runpy.run_path(str(Path(__file__).with_name("native.py")))


class ProviderCanaryTests(unittest.TestCase):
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
