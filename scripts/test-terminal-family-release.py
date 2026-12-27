#!/usr/bin/env python3
"""Exercise false-pass cases in the family build-input gate."""
from copy import deepcopy
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import runpy
import shutil
import subprocess
import struct
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import uuid
import zlib


SCRIPT = Path(__file__).with_name("terminal-family-release.py")
GATE = runpy.run_path(str(SCRIPT))
CANDIDATE = runpy.run_path(str(SCRIPT.with_name("terminal-family-eva-candidate.py")))
PRODUCTION_BUILD = runpy.run_path(str(SCRIPT.with_name("terminal-family-production-build.py")))
RUNNER = CANDIDATE["RUNNER"]
REVISION = "a" * 40
CORE = GATE["CORE_URL"]


class CandidateGateTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("cargo"), "Cargo is needed for warm-cache verification")
    def test_exported_source_rebuilds_with_an_older_archive_timestamp(self):
        extract = PRODUCTION_BUILD["extract_production_source"]
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            target = root / "target"
            for text in ("earlier", "current"):
                source = root / text
                source.mkdir()
                data = io.BytesIO()
                with tarfile.open(fileobj=data, mode="w") as archive:
                    for name, content in {
                        "Cargo.toml": '[package]\nname="warm-export"\nversion="0.1.0"\nedition="2021"\n',
                        "src/main.rs": f'fn main() {{ println!("{text}"); }}\n',
                    }.items():
                        payload = content.encode()
                        info = tarfile.TarInfo(name)
                        info.mode = 0o644
                        info.mtime = 1
                        info.size = len(payload)
                        archive.addfile(info, io.BytesIO(payload))
                extract(data.getvalue(), source)
                self.assertGreater((source / "src/main.rs").stat().st_mtime, 1)
                log = subprocess.check_output(
                    ["cargo", "build", "--offline", "--target-dir", str(target), "--message-format=json"],
                    cwd=source, stderr=subprocess.PIPE, text=True,
                )
                artifact, = [row for row in map(json.loads, log.splitlines())
                             if row.get("reason") == "compiler-artifact" and row.get("executable")]
                self.assertFalse(artifact["fresh"], text)
                self.assertEqual(subprocess.check_output([artifact["executable"]], text=True).strip(), text)

    def test_freeze_preserves_clean_core_commit_and_captures_dirty_frontend(self):
        git = GATE["git"]
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch) / "working"
            out = Path(scratch) / "frozen"
            core, app = (root / name for name in ("jterm_core", "anvil"))
            for repo in (core, app):
                repo.mkdir(parents=True)
                git(repo, "init", "-q", "--object-format=sha1")

            def commit(repo):
                git(repo, "add", ".")
                git(repo, "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                    "-c", "commit.gpgsign=false", "commit", "-qm", "locked input")
                return git(repo, "rev-parse", "HEAD").decode().strip()

            (core / "Cargo.toml").write_text("source\n")
            core_head = commit(core)
            (app / "core-pin").write_text(core_head)
            (app / "main.rs").write_text("before edit\n")
            app_head = commit(app)
            (app / "main.rs").write_text("after edit\n")
            (app / "new.rs").write_text("new input\n")

            def capture_pin(source, commits):
                pin = (source / "anvil/core-pin").read_text()
                return {"common_core_mismatches": {} if commits["jterm_core"] == pin else {"anvil": pin}}

            checkouts = ("jterm_core", "anvil")
            release = {"EVA_REPOSITORIES": checkouts, "eva_snapshot": capture_pin}
            with patch.dict(CANDIDATE["freeze"].__globals__, CHECKOUTS=checkouts, RELEASE=release):
                manifest = CANDIDATE["freeze"](root, out)
                self.assertEqual(CANDIDATE["load_candidate"](out), manifest)
                self.assertEqual(manifest["build_dependency_policy"], CANDIDATE["BUILD_DEPENDENCY_POLICY"])
                without_policy = dict(manifest)
                del without_policy["build_dependency_policy"]
                CANDIDATE["save_json"](out / "candidate.json", without_policy)
                with self.assertRaisesRegex(ValueError, "source identity changed"):
                    CANDIDATE["load_candidate"](out)
            self.assertEqual(manifest["sources"]["jterm_core"]["snapshot_commit"], core_head)
            self.assertEqual(manifest["sources"]["anvil"]["production_head"], app_head)
            self.assertNotEqual(manifest["sources"]["anvil"]["snapshot_commit"], app_head)
            self.assertEqual(manifest["recorded_pins_and_capabilities"]["common_core_mismatches"], {})
            self.assertEqual(git(out / "source/anvil", "show", "HEAD:main.rs"), b"after edit\n")
            self.assertEqual(git(out / "source/anvil", "show", "HEAD:new.rs"), b"new input\n")

    def test_promoted_candidate_builds_recovery_from_the_manifest_default(self):
        with tempfile.TemporaryDirectory() as scratch:
            source = Path(scratch)
            feature = GATE["EVA_RECOVERY_FEATURE"]
            flags = CANDIDATE["recovery_build_flags"]
            for app in ("anvil", "aether"):
                with self.subTest(app=app):
                    manifest = source / app / Path(GATE["desktop_lock_path"](app)).with_name("Cargo.toml")
                    manifest.parent.mkdir(parents=True)
                    opt_in = f"[features]\n{feature} = []\n"
                    manifest.write_text(opt_in)
                    self.assertEqual(flags(source, app), ["--features", feature])
                    manifest.write_text(opt_in + f'default = ["{feature}"]\n')
                    self.assertEqual(flags(source, app), [])

    def test_source_capabilities_follow_provider_wrappers_and_native_host_constructor(self):
        support = GATE["eva_adapter_support"]
        host = """
            const FEATURES: [HostFeature; 3] = [
                HostFeature::WithdrawalResumeV1,
                HostFeature::CognitionDelegationV1,
                HostFeature::ConversationContextV1,
            ];
            features.push(HostFeature::X11LossV1);
            client.send(Request::X11LossClaim { window_xid })?;
        """
        protocol = "enum HostFeature { X11LossV1 }"
        provider = "fn dialogue() { Ok(Request::DialogueStart { text }) }"
        versions = dict(continuous_context=True, stream=True, host_restart_recovery=True,
                        native_x11_owner_loss=True)
        native_adapter = """
            SharedHost::from_env_delegating_with_x11(app, capability, xid, wake);
            let request = host.provider_card.dialogue(role, text);
            host.take_handoff();
            host.send(Request::MemoryList { scope });
            host.send(Request::MemoryUse { scopes });
            let binding = work_card::reserve_handoff(&window, operation_id).await?;
            tasks.execute_with_eva_binding(action, Some(binding));
        """
        cargo = {"eva-handoff-recovery": []}
        ceiling, wired = support(native_adapter, host, protocol, provider, cargo, versions)
        self.assertEqual(ceiling, ["WithdrawalResumeV1", "CognitionDelegationV1",
                                   "ConversationContextV1", "X11LossV1"])
        for capability in ("dialogue", "continuous_context", "stream", "handoff", "memory_sources",
                           "host_restart_recovery", "native_x11_owner_loss"):
            self.assertTrue(wired[capability], capability)

        pending_adapter = native_adapter.replace(
            "from_env_delegating_with_x11(app, capability, xid, wake)",
            "from_env_delegating_pending_x11(app, capability, wake)",
        )
        self.assertEqual(support(pending_adapter, host, protocol, provider, cargo, versions),
                         (ceiling, wired))
        no_claim = host.replace("client.send(Request::X11LossClaim { window_xid })?;", "")
        pending_ceiling, pending_wired = support(
            pending_adapter, no_claim, protocol, provider, cargo, versions)
        self.assertNotIn("X11LossV1", pending_ceiling)
        self.assertFalse(pending_wired["native_x11_owner_loss"])

        # The Work-role fallback still emits the original request. The native
        # constructor does not change where this feature is negotiated.
        legacy_adapter = "SharedHost::from_env(app, capability, wake); Request::DialogueStart { text }"
        ceiling, wired = support(legacy_adapter, host, protocol, "", cargo, versions)
        self.assertEqual(ceiling, ["WithdrawalResumeV1", "ConversationContextV1"])
        self.assertTrue(wired["dialogue"])
        self.assertFalse(wired["handoff"])
        self.assertFalse(wired["native_x11_owner_loss"])

        # Declaring a host feature or an adapter call isn't enough on its own.
        unbound = native_adapter.replace("tasks.execute_with_eva_binding(action, Some(binding));", "")
        ceiling, wired = support(unbound, host, "", "", cargo, versions)
        self.assertNotIn("X11LossV1", ceiling)
        self.assertFalse(wired["dialogue"])
        self.assertFalse(wired["host_restart_recovery"])
        self.assertFalse(wired["native_x11_owner_loss"])

        ceiling, wired = support(native_adapter, host, protocol, provider, cargo, versions, legacy=True)
        self.assertNotIn("CognitionDelegationV1", ceiling)
        self.assertFalse(wired["dialogue"])
        self.assertFalse(wired["memory_sources"])
        self.assertFalse(wired["handoff"])
        self.assertTrue(wired["host_restart_recovery"])
        self.assertNotIn("native_x11_owner_loss", wired)

    @unittest.skipUnless(shutil.which("cargo"), "Cargo is needed for locked feature resolution")
    def test_locked_metadata_distinguishes_default_and_recovery_features(self):
        with tempfile.TemporaryDirectory() as scratch:
            repo = Path(scratch)
            (repo / "src").mkdir()
            (repo / "src/lib.rs").touch()
            (repo / "Cargo.toml").write_text("""
                [package]
                name = "release-feature-fixture"
                version = "0.1.0"
                edition = "2024"
                [features]
                default = ["baseline"]
                baseline = []
                eva-handoff-recovery = []
            """)
            subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=repo, check=True, timeout=15)
            git = GATE["git"]
            git(repo, "init", "-q", "--object-format=sha1")
            git(repo, "add", ".")
            git(repo, "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                "-c", "commit.gpgsign=false", "commit", "-qm", "test release features")
            revision = git(repo, "rev-parse", "HEAD").decode().strip()
            args = (repo, revision, "Cargo.lock", "x86_64-unknown-linux-gnu", True)
            resolve = GATE["resolved_features"]
            self.assertEqual(resolve(*args)[0]["features"], ["baseline", "default"])
            recovery = GATE["EVA_RECOVERY_FEATURE"]
            self.assertEqual(resolve(*args, feature=recovery)[0]["features"], ["baseline", "default", recovery])

    def test_recovery_gate_rejects_legacy_or_incomplete_feature_records(self):
        graph = GATE["EVA_RECOVERY_GRAPH"]
        feature = GATE["EVA_RECOVERY_FEATURE"]
        check = GATE["require_eva_recovery_graphs"]
        record = {
            "cargo_feature_target": "x86_64-unknown-linux-gnu",
            "applications": {},
        }
        for app in GATE["APP_LOCKS"]:
            root = {"name": "tauri-terminal-lab" if app == "aether" else app,
                    "version": "0.1.0", "source": "path", "features": [feature]}
            record["applications"][app] = {"cargo_graphs": {GATE["desktop_lock_path"](app): {graph: [root]}}}
        with self.assertRaisesRegex(ValueError, "expected an Eva input record"):
            check(record)
        record["eva_input_revision"] = GATE["EVA_INPUT_REVISION"]
        check(record)
        record["applications"]["aether"]["cargo_graphs"]["src-tauri/Cargo.lock"].pop(graph)
        with self.assertRaisesRegex(ValueError, "missing locked recovery feature graph: aether"):
            check(record)

    def test_recovery_graph_requires_the_exact_desktop_root_feature(self):
        # Exercise the same --verify preflight against a released input schema.
        manifest = SCRIPT.parents[1] / "docs/architecture/family-eva-release-candidate-2026-11-30.json"
        record = json.loads(manifest.read_text())
        check = GATE["require_eva_recovery_graphs"]
        check(record)
        feature = GATE["EVA_RECOVERY_FEATURE"]
        graph = GATE["EVA_RECOVERY_GRAPH"]
        for app in GATE["APP_LOCKS"]:
            lock = GATE["desktop_lock_path"](app)
            package = "tauri-terminal-lab" if app == "aether" else app
            root = next(row for row in record["applications"][app]["cargo_graphs"][lock][graph]
                        if row["name"] == package and row["source"] == "path")
            for label, rows in (
                ("only dependency enables feature", [{**root, "features": []}, {**root, "name": "companion-host"}]),
                ("wrong source", [{**root, "source": "registry+test"}]),
                ("duplicate local roots", [root, root]),
                ("malformed feature list", [{**root, "features": feature}]),
                ("similarly named feature", [{**root, "features": [feature + "-test"]}]),
            ):
                with self.subTest(app=app, mutation=label):
                    broken = deepcopy(record)
                    broken["applications"][app]["cargo_graphs"][lock][graph] = rows
                    with self.assertRaisesRegex(ValueError, f"{app}/{lock}: expected one local {package} root"):
                        check(broken)

    def test_effective_core_graph_rejects_mixed_git_and_local_packages(self):
        root = Path("/candidate/jterm_core")
        paths = {"jterm_core": root, "jterm_engine": root / "crates/jterm_engine"}
        real = {"id": "local-engine", "name": "jterm_engine", "version": "0.1.0",
                "manifest_path": str(paths["jterm_engine"] / "Cargo.toml"), "source": None}
        node = {"id": real["id"], "features": ["fixtures"]}
        metadata = {"resolve": {"nodes": [node]}, "packages": [real]}
        self.assertEqual(RUNNER["effective_core_graph"](metadata, paths)["jterm_engine"]["features"], ["fixtures"])
        metadata["resolve"]["nodes"].append({"id": "git-engine", "features": []})
        metadata["packages"].append({**real, "id": "git-engine", "source": f"git+{CORE}#{REVISION}"})
        with self.assertRaisesRegex(ValueError, "retained an upstream core package"):
            RUNNER["effective_core_graph"](metadata, paths)

    def test_effective_jagent_rejects_substituted_path_and_wrong_revision(self):
        url = "git+https://github.com/beamiter/jagent.git"
        source = f"{url}?rev={REVISION}#{REVISION}"
        other = "b" * 40
        with tempfile.TemporaryDirectory() as scratch:
            lock = Path(scratch) / "Cargo.lock"
            lock.write_text(f'[[package]]\nname = "jagent"\nversion = "0.7.0"\nsource = "{source}"\n')
            expected = RUNNER["locked_jagent_packages"](lock)
        self.assertEqual(expected, [{"version": "0.7.0", "source": source, "revision": REVISION}])
        package = {"id": "jagent-id", "name": "jagent", "version": "0.7.0", "source": source}
        metadata = {"resolve": {"nodes": [{"id": package["id"]}]}, "packages": [package]}
        check = RUNNER["effective_jagent_packages"]
        self.assertEqual(check(metadata, expected), expected)
        for replacement, error in (
            (None, "expected an immutable Git source"),
            (f"{url}?rev={REVISION}#{other}", "expected an immutable Git source"),
            (f"{url}?rev={other}#{other}", "resolved packages differ"),
        ):
            with self.subTest(source=replacement), self.assertRaisesRegex(ValueError, error):
                check({**metadata, "packages": [{**package, "source": replacement}]}, expected)
        self.assertEqual(check({**metadata, "resolve": {"nodes": []}}, []), [])
        with self.assertRaisesRegex(ValueError, "resolved packages differ"):
            check({**metadata, "resolve": {"nodes": []}}, expected)

    def test_candidate_rejects_effective_lock_replacement_despite_matching_jagent_metadata(self):
        url = "git+https://github.com/beamiter/jagent.git"
        source = f"{url}?rev={REVISION}#{REVISION}"
        other = "b" * 40
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            lock = root / "Cargo.lock"
            lock_input = f'[[package]]\nname = "jagent"\nversion = "0.7.0"\nsource = "{source}"\n'
            lock.write_text(lock_input)
            core = root / "jterm_core"
            packages = [
                {"id": "core-id", "name": "jterm_core", "version": "0.1.0",
                 "manifest_path": str(core / "Cargo.toml"), "source": None},
                {"id": "jagent-id", "name": "jagent", "version": "0.7.0", "source": source},
            ]
            nodes = [{"id": package["id"], "features": []} for package in packages]
            metadata = {"resolve": {"root": "core-id", "nodes": nodes}, "packages": packages}

            def output(command, **kwargs):
                if command[0] == "rustc":
                    return "host: x86_64-unknown-linux-gnu\n"
                lock.write_text(lock_input.replace(REVISION, other))
                return json.dumps(metadata)

            receipt = root / "receipt.json"
            with patch.object(subprocess, "check_output", side_effect=output), patch.object(subprocess, "Popen") as build:
                with self.assertRaisesRegex(ValueError, "effective lock differs"):
                    RUNNER["candidate_build"](root, {"jterm_core": core}, [], ["build"], {}, receipt)
                build.assert_not_called()
            self.assertFalse(receipt.exists())

    def test_verifier_checks_locked_jagent_in_both_retained_receipt_and_effective_lock(self):
        source = f"git+https://github.com/beamiter/jagent.git?rev={REVISION}#{REVISION}"
        content = f'[[package]]\nname = "jagent"\nversion = "0.7.0"\nsource = "{source}"\n'
        lock_name = "effective.Cargo.lock"
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            declared = root / "source/aether/src-tauri/Cargo.lock"
            declared.parent.mkdir(parents=True)
            declared.write_text(content)
            effective = root / lock_name
            effective.write_text(content)
            expected = {"source_policy": "locked_git", "packages": RUNNER["locked_jagent_packages"](declared)}
            check = CANDIDATE["locked_jagent_proof"]
            cargo = {"effective_lock_file": lock_name, "jagent": expected}
            receipt = root / "receipt.json"
            self.assertEqual(check(root, "aether", receipt, cargo), expected)
            with self.assertRaisesRegex(ValueError, "JAgent differs"):
                check(root, "aether", receipt, {"effective_lock_file": lock_name})
            effective.write_text(content.replace(REVISION, "b" * 40))
            with self.assertRaisesRegex(ValueError, "JAgent differs"):
                check(root, "aether", receipt, cargo)

    def test_raw_case_requires_correct_scope_result_and_binary(self):
        case = "api.text"
        probe = {"schema": "eva-candidate-probe/v1", "scope": "local_ipc", "cases": {case: "passed"},
                 "binary_sha256": {"jcompaniond": "a" * 64}}
        self.assertEqual(CANDIDATE["proof_for"](case, probe), (None, {}))
        probe["scope"] = "openai_live"
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            raw = directory / "raw.json"
            raw.write_text(json.dumps(probe))
            record = directory / "evidence" / f"{case}.json"
            record.parent.mkdir()
            record.write_text(json.dumps({
                "schema": "eva-candidate-observation/v1", "case": case, "result": "passed",
                "report": CANDIDATE["artifact"](directory, raw), "binary_sha256": probe["binary_sha256"],
            }))
            builds = {"jcompaniond": {"binaries": {"jcompaniond": {"sha256": "b" * 64}}}}
            verify = CANDIDATE["verify_case"]
            self.assertEqual(verify(directory, case, ("jcompaniond",), builds)["result"], "unaccepted")
            builds["jcompaniond"]["binaries"]["jcompaniond"]["sha256"] = "a" * 64
            self.assertEqual(verify(directory, case, ("jcompaniond",), builds)["result"], "passed")
            raw.write_text("{}")
            self.assertEqual(verify(directory, case, ("jcompaniond",), builds)["result"], "failed")

    def test_aether_x11_loss_requires_native_generations_and_exact_production_builds(self):
        case = "native.aether.permanent_x11_owner_loss"
        targets = CANDIDATE["required_cases"]()[case]
        self.assertEqual(targets, ("aether", "jcompaniond", "jwm"))
        old = {"host_id": "aether-old", "boot_id": "boot-a", "companion_id": "eva",
               "epoch": 1, "incarnation": 1, "surface_id": "eva-overlay"}
        new = {**old, "host_id": "aether-new", "boot_id": "boot-b", "epoch": 2}
        owner = {"pid": 61, "start_ticks": 20, "x11_window": 33}
        successor = {**owner, "pid": 62, "start_ticks": 25}
        hashes = {"aether": "a" * 64, "jcompaniond": "b" * 64, "jwm": "c" * 64}
        observer = {"pid": 60, "start_ticks": 18, "executable_sha256": hashes["jwm"]}
        binding = {"version": "v1", "session_id": "private-seat", "token": old, "binding_id": "first",
                   "observer_generation": f"60:18:{'a' * 32}",
                   "server_generation": "3cf44a2e-4784-42c0-94da-bfefd900badc:55:17",
                   "root_xid": 1, "window_xid": 33, "window_generation": 7,
                   "route_generation": 1, "enrollment_serial": 2,
                   "owner_pid": owner["pid"], "owner_start_ticks": owner["start_ticks"]}
        new_binding = {**binding, "token": new, "binding_id": "second", "window_generation": 14,
                       "route_generation": 6, "enrollment_serial": 7,
                       "owner_pid": successor["pid"], "owner_start_ticks": successor["start_ticks"]}
        receipt = {"binding": binding, "destroy_serial": 3, "purge_serial": 4, "frame_serial": 5,
                   "submitted_sbc": 51, "completed_sbc": 51}
        before = {"session_id": binding["session_id"], "companion_id": "eva", "boot_id": "boot-a", "epoch": 1,
                  "phase": "active", "possible_body": old, "retired_tokens": [], "x11_loss_binding": binding}
        cleared = {**before, "phase": "unplaced", "boot_id": "boot-b", "possible_body": None,
                   "retired_tokens": [old], "x11_loss_binding": None, "last_x11_loss_receipt": receipt}
        after = {**cleared, "phase": "active", "possible_body": new, "epoch": 2, "x11_loss_binding": new_binding}
        report = {"schema": "eva-candidate-probe/v1", "scope": "native_desktop", "cases": {case: "passed"},
                  "backend": "x11", "compositor": "jwm", "binary_sha256": hashes, "screenshot_dimensions": [1, 1],
                  "original_token": old, "successor_token": new, "original_owner": owner,
                  "successor_owner": successor, "live_observer": observer, "native_loss_receipt": receipt,
                  "old_daemon_pid": 63, "restarted_daemon_pid": 64, "native_samples": [],
                  "private_x11": {"display": ":1171", "xwayland": {"pid": 55, "start_ticks": 17,
                                  "executable_sha256": "d" * 64}, "sway": {"pid": 54, "start_ticks": 16,
                                  "executable_sha256": "e" * 64}, "extensions_and_swap": {
                                  "xres": True, "tfp": True, "oml": True, "direct": True,
                                  "gl_renderer": "Intel", "submitted_sbc": 1, "completed_sbc": 1}}}

        def png_chunk(kind, content):
            checksum = zlib.crc32(kind + content)
            return struct.pack(">I", len(content)) + kind + content + struct.pack(">I", checksum)

        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            directory = root / "candidate"
            directory.mkdir()
            stages = CANDIDATE["AETHER_X11_LOSS_STAGES"]
            for stage, journal, color in zip(stages, (before, before, cleared, after), (45, 0, 0, 57)):
                shot = root / f"{stage}.png"
                shot.write_bytes(b"\x89PNG\r\n\x1a\n"
                                 + png_chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0))
                                 + png_chunk(b"IDAT", zlib.compress(bytes((0, color, color, color))))
                                 + png_chunk(b"IEND", b""))
                report["native_samples"].append({"stage": stage, "journal": journal, "screenshot": shot.name,
                                                  "sha256": CANDIDATE["SHA256"](shot)})
            proof = CANDIDATE["proof_for"]
            self.assertEqual(proof(case, report), ("passed", hashes))
            for name, mutate in (
                ("case flag only", lambda row: row.pop("native_loss_receipt")),
                ("missing phase screenshot", lambda row: row["native_samples"].pop(1)),
                ("same native lifetime", lambda row: row["native_samples"][3]["journal"]["x11_loss_binding"]
                    .update(window_generation=7)),
                ("wrong X server generation", lambda row: row["private_x11"]["xwayland"].update(start_ticks=19)),
                ("stale receipt generation", lambda row: row["original_owner"].update(start_ticks=19)),
                ("frame before complete purge", lambda row: row["native_loss_receipt"].update(frame_serial=4)),
                ("no completed swap", lambda row: row["native_loss_receipt"].update(completed_sbc=50)),
                ("no coordinator restart", lambda row: row.update(restarted_daemon_pid=63)),
                ("changed Eva identity", lambda row: row["successor_token"].update(companion_id="other")),
            ):
                with self.subTest(name=name):
                    invalid = deepcopy(report)
                    mutate(invalid)
                    self.assertEqual(proof(case, invalid), (None, {}))

            raw = root / "report.json"
            raw.write_text(json.dumps(report))
            builds = {target: {"result": "passed", "action": "build",
                               "receipt": {"path": f"builds/{target}/production/receipt.json"},
                               "binaries": {CANDIDATE["PRIMARY_BINARIES"][target]: {"sha256": hashes[target]}}}
                      for target in targets}
            register, verify = CANDIDATE["register_case"], CANDIDATE["verify_case"]

            def build(_directory, project, _candidate, variant):
                self.assertEqual(variant, "production")
                return builds[project]

            with patch.dict(register.__globals__, load_candidate=lambda _: {}, verify_build=build):
                binaries = builds["jwm"]["binaries"]
                binaries["jwm"]["sha256"] = "f" * 64
                with self.assertRaisesRegex(ValueError, "all three exact production build receipts"):
                    register(directory, case, raw)
                self.assertFalse((directory / "evidence").exists())
                binaries["jwm"]["sha256"] = hashes["jwm"]
                record = register(directory, case, raw)
            self.assertEqual(verify(directory, case, targets, builds)["result"], "passed")
            builds["jcompaniond"]["receipt"]["path"] = "builds/jcompaniond/fixture/receipt.json"
            self.assertEqual(verify(directory, case, targets, builds)["result"], "unaccepted")
            builds["jcompaniond"]["receipt"]["path"] = "builds/jcompaniond/production/receipt.json"

            # Even a rewritten checksum cannot turn a header into a complete PNG.
            observation = json.loads(record.read_text())
            retained = directory / observation["report"]["path"]
            shot = retained.with_name("original.png")
            shot.write_bytes(shot.read_bytes()[:24])
            report["native_samples"][0]["sha256"] = CANDIDATE["SHA256"](shot)
            retained.write_text(json.dumps(report))
            observation["report"] = CANDIDATE["artifact"](directory, retained)
            observation["screenshots"][0] = CANDIDATE["artifact"](directory, shot)
            record.write_text(json.dumps(observation))
            result = verify(directory, case, targets, builds)
            self.assertEqual(result["result"], "failed")
            self.assertIn("screenshots are incomplete", result["reason"])

    def test_scan_captures_worktree_drift_including_untracked_source(self):
        with tempfile.TemporaryDirectory() as scratch:
            repo = Path(scratch)
            GATE["git"](repo, "init", "--quiet")
            (repo / ".gitignore").write_text("target/\n")
            (repo / "source.rs").write_text("fn main() {}")
            before = CANDIDATE["scan"](repo)
            (repo / "target").mkdir()
            (repo / "target/object").write_text("ignored")
            self.assertEqual(CANDIDATE["scan"](repo), before)
            (repo / "source.rs").write_text("fn main() { drop(1); }")
            self.assertNotEqual(CANDIDATE["scan"](repo), before)

    def test_handoff_restart_checks_named_scenarios_when_suite_grows(self):
        case = "ipc.handoff_restart_unknown_or_bound"
        proof = CANDIDATE["proof_for"]
        hashes = {"jcompaniond": "a" * 64, "jterm-sessiond": "b" * 64}
        report = {"schema": 1, "scope": "Run the coordinator and real session host together",
                  "passed": True, "tests": 2, "daemon_sha256": hashes["jcompaniond"],
                  "workspace_sha256": hashes["jterm-sessiond"]}
        self.assertEqual(proof(case, report), ("passed", hashes))
        report["tests"] = 3
        self.assertEqual(proof(case, report), (None, {}))
        report["test_cases"] = ["test_exact_workspace_evidence_survives_gui_loss_until_workspace_crashes",
                                "test_wrong_origin_revision_keeps_the_task_unknown",
                                "test_real_validation_settles_the_same_handoff_after_review"]
        self.assertEqual(proof(case, report), ("passed", hashes))
        report["passed"] = False
        self.assertEqual(proof(case, report), ("failed", hashes))
        report["test_cases"][1] = report["test_cases"][2]
        self.assertEqual(proof(case, report), (None, {}))

    def test_gtk_wayland_evidence_checks_client_grid_output_and_png_geometry(self):
        proof = CANDIDATE["proof_for"]
        case = "native.forge.scale_150"
        grid = {"columns": 30, "rows": 50}
        hashes = {"forge": "a" * 64, "jcompaniond": "b" * 64}
        with tempfile.TemporaryDirectory(prefix="eva-native-") as temporary:
            root = Path(temporary)
            report = {"app": "forge", "result": "passed", "native_backend": "Wayland", "compositor": "sway",
                      "root": str(root), "binary_sha256": {**hashes, "sway": "c" * 64}, "widths": {},
                      "compositor_identity": {"pid": 100, "start_ticks": 6, "executable_sha256": "c" * 64},
                      "display": {"name": "wayland-1", "ipc_socket": "sway-ipc.1000.100.sock", "client_shell": "xdg_shell"},
                      "output_scales": {"HEADLESS-1": 1.5, "HEADLESS-2": 1},
                      "output_details": [{"name": name, "scale": scale, "rect": {"width": 1840, "height": 1100},
                                          "current_mode": {"width": int(1840 * scale), "height": int(1100 * scale)}}
                                         for name, scale in (("HEADLESS-1", 1.5), ("HEADLESS-2", 1))],
                      "original_container_id": 9, "moves": []}
            for width in (360, 720, 1280):
                report["widths"][str(width)] = {
                    "result": "passed", "output": "HEADLESS-1", "observed_width": width,
                    "observed_client_width": width, "observed_compositor_width": width,
                    "layout": "full", "editor_x": 0, "editor_width": width - 90,
                    "before": grid.copy(), "after": grid.copy(), "restored": grid.copy(),
                    "screenshot": str(root / f"logical-width-{width}.png"),
                }
            for output in ("HEADLESS-2", "HEADLESS-1"):
                report["moves"].append({"output": output, "scale": report["output_scales"][output],
                                        "container_id": 9, "same_host_and_pty": True,
                                        "screenshot": str(root / f"moved-to-{output}.png")})
            self.assertEqual(proof(case, report), ("passed", hashes))
            self.assertEqual(proof("native.forge.scale_100", report), (None, {}))
            self.assertEqual(proof("native.forge.validated_presentation", report), (None, {}))
            move_case = "native.forge.multiple_displays"
            self.assertEqual(proof(move_case, report), ("passed", hashes))
            report["moves"][1]["container_id"] = 8
            self.assertEqual(proof(move_case, report), (None, {}))
            shot_name = "logical-width-720.png"
            spec = CANDIDATE["screenshot_specs"](case, report)[shot_name]
            shot = root / shot_name
            png_header = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"
            shot.write_bytes(png_header + struct.pack(">II", 1840, 1100))
            self.assertFalse(CANDIDATE["image_matches"](shot, spec))
            shot.write_bytes(png_header + struct.pack(">II", 2760, 1650))
            self.assertTrue(CANDIDATE["image_matches"](shot, spec))
            self.assertFalse(CANDIDATE["image_matches"](shot, spec._replace(sha256="0" * 64)))
            report["widths"]["720"]["observed_client_width"] = 719
            self.assertEqual(proof(case, report), (None, {}))
            report["widths"]["720"]["observed_client_width"] = 720
            report["widths"]["720"]["restored"]["columns"] += 1
            self.assertEqual(proof(case, report), (None, {}))

    def test_graphical_relogin_requires_fresh_desktop_native_retirement_and_provider_receipts(self):
        case = "native.desktop_restart_connection_and_body"
        proof = CANDIDATE["proof_for"]
        before = {"observer_connected": True, "display_pid": 12, "jwm_pid": 13, "coordinator_pid": 14,
                  "xdg_session": "old-session", "dbus_address": "old-bus", "wm_instance_id": "old-wm"}
        after = {"observer_connected": True, "display_pid": 22, "jwm_pid": 23, "coordinator_pid": 24,
                 "xdg_session": "new-session", "dbus_address": "new-bus", "wm_instance_id": "new-wm"}
        old = {"host_id": "old-forge", "boot_id": "old-boot", "companion_id": "eva", "epoch": 1}
        new = {"host_id": "new-forge", "boot_id": "new-boot", "companion_id": "eva", "epoch": 3}
        provider = {"cloud_mode": "local", "local_credential_checked": True,
                    "displayed_summary": "Local companion · Credential check available"}
        report = {"schema": "eva-candidate-probe/v1", "scope": "native_desktop", "cases": {case: "passed"},
                  "restart_scope": "graphical_session", "old_desktop_stopped": True, "before": before, "after": after,
                  "retirement": {"token": old, "phase": "unplaced", "journal_epoch": 2,
                                 "native_window_closed": True, "durably_retired": True,
                                 "native_receipt": {"serial": 5, "presented_us": 12}}, "new_body": new,
                  "provider_preferences_sha256": "a" * 64, "provider_before": provider, "provider_after": provider.copy(),
                  "samples": []}
        for label, journal, visible in (
                ("old-body-present", {"phase": "active", "possible_body": old}, ["forge"]),
                ("new-body-present", {"phase": "active", "possible_body": new}, ["forge"]),
                ("old-session-retired", {"possible_body": None, "retired_tokens": [old]}, []),
                ("provider-paused", {}, []), ("provider-persisted", {}, [])):
            report["samples"].append({"label": label, "journal": journal, "visible_body_windows": visible,
                                      "screenshot": f"{label}.png", "sha256": "b" * 64})
        self.assertEqual(proof(case, report)[0], "passed")
        after["xdg_session"] = before["xdg_session"]
        self.assertEqual(proof(case, report), (None, {}))
        after["xdg_session"] = "new-session"
        report["retirement"]["native_receipt"]["presented_us"] = 0
        self.assertEqual(proof(case, report), (None, {}))
        report["retirement"]["native_receipt"]["presented_us"] = 12
        report["provider_after"]["local_credential_checked"] = False
        self.assertEqual(proof(case, report), (None, {}))

    def test_candidate_receipt_checks_media_and_nested_gtk_helper_paths(self):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            output = CANDIDATE["build_directory"](directory, "forge", "development")
            output.mkdir(parents=True)
            identity = {"candidate_sha256": "a" * 64, "sources": {"jterm_core": {"sha256": "b" * 64}}}
            log = output / "build.log"
            log.write_text("test build\n")
            core = {name: {"manifest": RUNNER["CORE_MANIFESTS"][name]}
                    for name in CANDIDATE["EXPECTED_CORE"]["forge"] | {"jterm_media", "jterm_pcre_subject"}}
            cargo = {"result": "passed", "effective_lock_sha256": "c" * 64,
                     "resolved_features": ["eva-handoff-recovery"], "effective_core_packages": core}
            receipt = {"schema": "eva-candidate-build/v1", "project": "forge", "action": "check",
                       "candidate_sha256": identity["candidate_sha256"], "exit_code": 0, "cargo": cargo,
                       "log": CANDIDATE["artifact"](directory, log)}

            def verify():
                (output / "cargo-receipt.json").write_text(json.dumps(cargo))
                (output / "receipt.json").write_text(json.dumps(receipt))
                return CANDIDATE["verify_build"](directory, "forge", identity, "development")["result"]

            self.assertEqual(verify(), "passed")
            for name, manifest in (("jterm_media", "other/Cargo.toml"),
                                   ("jterm_pcre_subject", "crates/jterm_pcre_subject/Cargo.toml"),
                                   ("unknown", None)):
                with self.subTest(name=name), patch.dict(core, {name: {"manifest": manifest}}):
                    self.assertEqual(verify(), "failed")

    def test_fixture_receipt_cannot_satisfy_production_build(self):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            output = directory / "builds" / "jcompaniond" / "production"
            output.mkdir(parents=True)
            identity = {"candidate_sha256": "a" * 64}
            receipt = {"schema": "eva-candidate-build/v1", "project": "jcompaniond", **identity,
                       "variant": "fixture", "command": ["cargo", "build", "--profile", "dev"]}
            (output / "receipt.json").write_text(json.dumps(receipt))
            result = CANDIDATE["verify_build"](directory, "jcompaniond", identity, "production")
            self.assertEqual(result["result"], "failed")
            self.assertIn("different artifact profile", result["reason"])

    def test_paired_input_requires_raw_samples_and_a_strictly_submillisecond_increment(self):
        case = "performance.aether.paired_input_p95_below_1ms"
        executable = "a" * 64
        sample = {"scope": "XTEST key through app PTY to visible XGetImage pixel", "status": "ok",
                  "actual_grid": [120, 40], "expected_executable_sha256": executable,
                  "host": {"executable_sha256": executable}, "kernel": "test-linux",
                  "display": ":9", "script_sha256": "b" * 64, "elapsed_ns": [1_000_000], "p95_ms": 1}
        report = {"schema": "eva-candidate-probe/v1", "scope": "paired_native_performance",
                  "cases": {case: "passed"}, "binary_sha256": {"aether": executable}, "eva_off": sample,
                  "eva_on": {**sample, "elapsed_ns": [1_999_999], "p95_ms": 1.999999}}
        proof = CANDIDATE["proof_for"]
        self.assertEqual(proof(case, report)[0], "passed")
        report["eva_on"]["elapsed_ns"] = [2_000_000]
        self.assertEqual(proof(case, report), (None, {}))
        report["eva_on"]["p95_ms"] = 2
        self.assertEqual(proof(case, report), (None, {}))
        report["cases"][case] = "failed"
        self.assertEqual(proof(case, report)[0], "failed")
        report["input_runs"] = [{"eva_enabled": enabled,
                                 "probe": {**(report["eva_on"] if enabled else sample), "display": f":{index}"}}
                                for index, enabled in enumerate((False, True, True, False))]
        self.assertEqual(proof(case, report)[0], "failed")
        report["input_runs"][2]["probe"]["kernel"] = "different-linux"
        self.assertEqual(proof(case, report), (None, {}))
        report["input_runs"][2]["probe"]["kernel"] = sample["kernel"]
        report["input_runs"] += [{"eva_enabled": enabled,
                                  "probe": {**(report["eva_on"] if enabled else sample), "display": f":{index}"}}
                                 for index, enabled in enumerate((True, False, False, True), start=4)]
        self.assertEqual(proof(case, report)[0], "failed")
        report["input_runs"][-1]["eva_enabled"] = False
        self.assertEqual(proof(case, report), (None, {}))

    def test_live_timing_accepts_roles_independently_and_requires_complete_samples(self):
        sample = {"passed": True, "stream": True, "fixture": "connection", "http": 200,
                  "model": "model-a", "first_output_text_ms": 20, "elapsed_ms": 30}
        row = {"samples": [sample] * 3, "first_output_text_ms": {"p50": 20, "p95": 20},
               "transport_complete_ms": {"p50": 30, "p95": 30}}
        report = {"schema": 1, "scope": "Real Responses fixed strict connection fixture",
                  "daemon_sha256": "a" * 64, "passed": False, "requested_samples_per_role": 3,
                  "roles": {"fast": row, "deep": {"samples": [sample, {"passed": False}]}}}
        proof = CANDIDATE["proof_for"]
        self.assertEqual(proof("api.fast_latency_p50_p95", report)[0], "passed")
        self.assertEqual(proof("api.deep_latency_p50_p95", report)[0], "failed")
        row["samples"].pop()
        self.assertEqual(proof("api.fast_latency_p50_p95", report), (None, {}))

    def test_idle_cpu_requires_two_complete_arms_from_exact_frontend(self):
        case = f"performance.forge.{CANDIDATE['IDLE_CPU']}"
        binary = "a" * 64
        hashes = {"forge": binary, "jcompaniond": "b" * 64, "jwm": "c" * 64}
        arm = {"elapsed_seconds": 600, "clock_ticks_per_second": 100, "cpu_ticks_before": 1000,
               "cpu_ticks_after": 1000, "measured_process_pid": 100, "measured_process_start_ticks": 10,
               "measured_executable_sha256": binary, "binary_sha256": hashes, "eva_enabled": False}
        second = {**arm, "eva_enabled": True, "measured_process_pid": 101, "cpu_ticks_after": 1299}
        report = {"scope": "paired independent Xvfb sessions with the same JWM/GLX and host binary",
                  "desktop_bar": "disabled in private measurement sessions", "app": "forge",
                  "binary_sha256": hashes, "idle_runs": [arm, second]}
        proof = CANDIDATE["proof_for"]
        self.assertEqual(proof(case, report)[0], "passed")
        second["cpu_ticks_after"] = 1300
        self.assertEqual(proof(case, report)[0], "failed")
        second["elapsed_seconds"] = 599.999
        self.assertEqual(proof(case, report), (None, {}))
        second.update(elapsed_seconds=600, measured_executable_sha256="d" * 64)
        self.assertEqual(proof(case, report), (None, {}))

    def test_daemon_memory_recomputes_the_full_eight_hour_measurement(self):
        case = CANDIDATE["DAEMON_MEMORY_CASE"]
        samples = [{"elapsed_s": index * 3600, "turns": index + 1, "memory_kib": {"Pss_Anon": 5000}}
                   for index in range(9)]
        report = {"schema": 1, "status": "finished", "candidate_sha256": "a" * 64, "samples": samples,
                  "scope": "Real private daemon with simulated OpenAI transport and a synthetic conversation",
                  "memory_field": "Pss_Anon", "baseline_mem_kib": {"Pss_Anon": 5000},
                  "duration_seconds": 28_800, "turn_interval_seconds": 3600,
                  "peak_increment_kib": 0, "last_quartile_growth_kib": 0}
        proof = CANDIDATE["proof_for"]
        self.assertEqual(proof(case, report)[0], "passed")
        samples[-1]["elapsed_s"] = 28_799
        self.assertEqual(proof(case, report), (None, {}))
        samples[-1]["elapsed_s"] = 28_800
        for sample in samples[-2:]:
            sample["memory_kib"]["Pss_Anon"] += 1025
        report.update(peak_increment_kib=1025, last_quartile_growth_kib=1025)
        self.assertEqual(proof(case, report)[0], "failed")

    def test_native_timing_requires_unique_correlated_presentation_and_real_threshold(self):
        case = "performance.forge.click_local_feedback_p95_at_most_100ms"
        report = {"schema": "eva-candidate-probe/v1", "scope": "native_timing", "clock": "CLOCK_MONOTONIC",
                  "cases": {case: "passed"}, "event_kind": "click", "workload": {"kind": "idle"},
                  "native_samples": [
                      {"event_id": str(index), "event_ns": 1, "frame": {
                          "event_id": str(index), "surface_id": "current", "serial": index + 1,
                          "presented_ns": 100_000_001, "protocol": "_NET_WM_FRAME_TIMINGS"}}
                      for index in range(2)]}
        proof = CANDIDATE["proof_for"]
        self.assertEqual(proof(case, report)[0], "passed")
        report["diagnostic"] = True
        self.assertEqual(proof(case, report), (None, {}))
        report["diagnostic"] = False
        report["native_samples"][1]["frame"]["serial"] = 1
        self.assertEqual(proof(case, report), (None, {}))
        report["native_samples"][1]["frame"].update(serial=2, presented_ns=100_000_002)
        report["cases"][case] = "failed"
        self.assertEqual(proof(case, report)[0], "failed")

    def test_animation_counter_applies_to_one_observed_mode(self):
        case = "performance.aether.hidden_animation_submissions_zero"
        sample = {"mode": "hidden", "started_ns": 1, "ended_ns": 10_000, "submissions_before": 3,
                  "submissions_after": 3, "counter": "eva_animation_submissions"}
        report = {"schema": "eva-candidate-probe/v1", "scope": "native_animation", "clock": "CLOCK_MONOTONIC",
                  "cases": {case: "passed"}, "animation_sample": sample}
        proof = CANDIDATE["proof_for"]
        self.assertEqual(proof(case, report)[0], "passed")
        sample["mode"] = "static"
        self.assertEqual(proof(case, report), (None, {}))

    def test_debian_rehearsal_keeps_the_actual_archives_and_installed_binary_hashes(self):
        case = CANDIDATE["AETHER_DEBIAN_CASE"]
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            packages = {
                f"{kind}_package_sha256": directory / "packages" / "aether" / variant / "package.deb"
                for kind, variant in (("previous", "historical"), ("candidate", "production"))
            }
            for name, archive in packages.items():
                archive.parent.mkdir(parents=True)
                archive.write_text(name)
            report = {"case": "INSTALL.LINUX.DEB.001", "clean_install": True, "upgraded": True,
                      "rolled_back": True, "terminfo_restored": True,
                      "candidate_binaries_sha256": {"tauri-terminal-lab": "a" * 64, "aether-terminal-host": "b" * 64},
                      **{name: CANDIDATE["SHA256"](path) for name, path in packages.items()}}
            raw = directory / "raw.json"
            raw.write_text(json.dumps(report))
            record = directory / "evidence" / f"{case}.json"
            record.parent.mkdir()
            status, hashes = CANDIDATE["proof_for"](case, report)
            record.write_text(json.dumps({"schema": "eva-candidate-observation/v1", "case": case, "result": status,
                                         "report": CANDIDATE["artifact"](directory, raw), "binary_sha256": hashes}))
            builds = {app: {"binaries": {app: {"sha256": digest}}} for app, digest in hashes.items()}
            verify = CANDIDATE["verify_case"]
            self.assertEqual(verify(directory, case, hashes, builds)["result"], "passed")
            packages["candidate_package_sha256"].write_text("changed")
            self.assertEqual(verify(directory, case, hashes, builds)["result"], "failed")


class ResponsesAcceptanceGateTests(unittest.TestCase):
    def raw_report(self):
        cases = []
        sequence = 0
        for fixture, count in (("text", 1), ("grounded", 1), ("tools", 4)):
            attempts, observations = [], []
            for number in range(1, count + 1):
                sequence += 1
                amounts = dict(attempt=number, request_bytes=910, input_upper_tokens=2958,
                               reserved_micro_usd=935, cumulative_reserved_micro_usd=935 * number,
                               estimated_micro_usd=16, elapsed_ms=20, http=200,
                               request_sha256=f"{sequence:064x}", response_id=f"resp_fixture_{sequence}",
                               response_model="gpt-6-luna", accounting="provider_usage")
                usage = dict(input_tokens=117, output_tokens=8, reasoning_tokens=0, total_tokens=125,
                             cache_read_tokens=0, cache_write_30m_tokens=0, cache_write_12h_tokens=0,
                             service_tier="default")
                streaming = fixture == "grounded"
                attempts.append(dict(amounts, fixture=fixture, model="gpt-6-luna", stream=streaming,
                                     first_output_text_ms=8 if streaming else None, usage=usage))
                observations.append(dict(amounts, reported_usage=usage.copy(), recomputed_reported_micro_usd=16))
            ledger = dict(active_reserve_micro_usd=0, open_reservations=0, unknown_billing=0,
                          monthly_spent_micro_usd=16 * count, spent_micro_usd=16 * count)
            cases.append(dict(fixture=fixture, attempts=attempts, receipt_observations=observations,
                              accounting_verified=True, passed=True, exit_code=0, error=None, ledger=ledger))
        return dict(schema="eva-responses-acceptance-report/v1", scope="openai_live", model="gpt-6-luna",
                    binary_sha256="a" * 64, manifest_sha256="b" * 64, proxy_policy="exact",
                    approved_network_policy_sha256="c" * 64, runtime_network_exact_sha256="c" * 64,
                    actual_requests=6, accounted_request_count=6, budget_micro_usd=30000,
                    cumulative_reserved_micro_usd=5610, estimated_micro_usd=96, unknown_billing=0,
                    unobserved_reservation_allowance_micro_usd=0, requests_dispatched_unknown=False,
                    started_at_unix=10, finished_at_unix=12, active_fixture="tools", passed=True,
                    invoice_verified=False, cases=cases, last_ledger=cases[-1]["ledger"].copy())

    def test_approval_bound_report_proves_only_the_four_exact_cases(self):
        prove = CANDIDATE["proof_for"]
        report = self.raw_report()
        passed = ("passed", {"jcompaniond": report["binary_sha256"]})
        for name in ("text", "strict", "read_tools", "usage"):
            self.assertEqual(prove(f"api.{name}", report), passed)
        for name in ("cancel", "graphical_startup", "three_turns_and_project_isolation",
                     "fast_latency_p50_p95", "work_latency_p50_p95", "deep_latency_p50_p95"):
            self.assertEqual(prove(f"api.{name}", report), (None, {}))
        legacy = dict(schema="eva-candidate-probe/v1", scope="openai_live",
                      cases={"api.text": "passed"}, binary_sha256=passed[1])
        self.assertEqual(prove("api.text", legacy), passed)

    def test_approval_bound_report_rejects_incomplete_evidence_and_unbalanced_usage(self):
        prove = CANDIDATE["proof_for"]
        mutations = {
            "missing fixture": lambda row: row["cases"].pop(),
            "missing tool request": lambda row: row["cases"][2]["attempts"].pop(),
            "fixture failed": lambda row: row["cases"][1].update(passed=False),
            "fixture not accounted": lambda row: row["cases"][0].update(accounting_verified=False),
            "dispatch unknown": lambda row: row.update(requests_dispatched_unknown=True),
            "unobserved reservation": lambda row: row.update(unobserved_reservation_allowance_micro_usd=1),
            "wrong digest": lambda row: row.update(binary_sha256="invalid"),
            "wrong request count": lambda row: row.update(accounted_request_count=5),
            "budget exceeded": lambda row: row.update(budget_micro_usd=5609),
            "wrong total cost": lambda row: row.update(estimated_micro_usd=95),
            "network policy changed": lambda row: row.update(runtime_network_exact_sha256="f" * 64),
            "missing SSE witness": lambda row: row["cases"][1]["attempts"][0].update(first_output_text_ms=None),
            "wrong response model": lambda row: row["cases"][1]["attempts"][0].update(response_model="gpt-6.2-sol"),
            "wrong token totals": lambda row: row["cases"][0]["attempts"][0]["usage"].update(total_tokens=128),
            "nonstandard tier": lambda row: row["cases"][0]["attempts"][0]["usage"].update(service_tier="priority"),
            "receipt cost mismatch": lambda row: row["cases"][0]["receipt_observations"][0].update(
                recomputed_reported_micro_usd=14),
            "open reservation": lambda row: row["cases"][2]["ledger"].update(open_reservations=1),
            "altered final ledger": lambda row: row["last_ledger"].update(spent_micro_usd=65),
        }
        for label, change in mutations.items():
            with self.subTest(label=label):
                report = self.raw_report()
                change(report)
                self.assertEqual(prove("api.usage", report), (None, {}))

    def test_register_and_verify_bind_the_production_daemon(self):
        register, verify = (CANDIDATE[name] for name in ("register_case", "verify_case"))
        report = self.raw_report()
        daemon = dict(result="passed", action="build", receipt={"path": "builds/jcompaniond/production/receipt.json"},
                      binaries={"jcompaniond": {"sha256": report["binary_sha256"]}})
        builds = {"jcompaniond": daemon}
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "run-report.json"
            source.write_text(json.dumps(report))
            with patch.dict(register.__globals__, load_candidate=lambda _: {},
                            verify_build=lambda _, _target, _candidate, _variant: daemon):
                register(root, "api.text", source)
                self.assertEqual(verify(root, "api.text", builds, builds)["result"], "passed")
                daemon["receipt"]["path"] = "builds/jcompaniond/fixture/receipt.json"
                self.assertEqual(verify(root, "api.text", builds, builds)["result"], "unaccepted")
                with self.assertRaisesRegex(ValueError, "exact production coordinator"):
                    register(root, "api.text", source)
                daemon["receipt"]["path"] = "builds/jcompaniond/production/receipt.json"
                daemon["binaries"] = {"jcompaniond": {"sha256": "f" * 64},
                                      "unrelated": {"sha256": report["binary_sha256"]}}
                self.assertEqual(verify(root, "api.text", builds, builds)["result"], "unaccepted")
                with self.assertRaisesRegex(ValueError, "exact production coordinator"):
                    register(root, "api.text", source)


class AetherWebKitTimingTests(unittest.TestCase):
    cancel_case = "performance.aether.cancel_local_feedback_p95_at_most_100ms"
    idle_case = "performance.aether.fact_visible_idle_p95_at_most_150ms"
    compile_case = "performance.aether.fact_visible_compile_output_p95_at_most_150ms"

    def sample_report(self, case):
        scenario = case.split(".")[-1]
        event, load, limit = CANDIDATE["NATIVE_LATENCY"][scenario]
        target = (("#eva-cancel", CANDIDATE["AETHER_CANCEL_TARGET"], "Reply stopped") if event == "cancel"
                  else ("Workspace::SaveNativeDraft", "#eva-open", "Ask Eva (1)"))
        profiles = CANDIDATE["aether_webkit_profiles"](scenario)
        hashes, instances, builds = {}, {}, {}
        for index, (name, variant) in enumerate(profiles.items()):
            digest = hex(index + 10)[-1] * 64
            hashes[name] = digest
            identity = {"pid": index + 10, "start_ticks": index + 90, "executable_sha256": digest}
            instances[name] = {"before": identity.copy(), "after": identity.copy()}
            builds[name] = {"result": "passed", "action": "build", "receipt": {
                "path": f"builds/{name}/{variant}/receipt.json"},
                "binaries": {CANDIDATE["PRIMARY_BINARIES"][name]: {"sha256": digest}}}
        report = {"schema": "eva-candidate-probe/v1", "scope": "native_pixel_timing",
                  "witness": CANDIDATE["AETHER_WEBKIT_WITNESS"], "baseline_mode": "per_sample",
                  "clock": "CLOCK_MONOTONIC", "backend": "x11", "compositor": "jwm",
                  "observation_semantics": "visible_pixel_upper_bound",
                  "pointer_source": "XTEST" if event == "cancel" else "workspace_socket",
                  "input_control": target[0], "target_control": target[1], "target_visible_text": target[2],
                  "event_kind": event, "workload": {"kind": load},
                  "environment": {"visible_target": "private X11 composite root", "device_pixel_ratio": 1},
                  "window_geometry": {"x": 10, "y": 30, "width": 40, "height": 40},
                  "region": {"x": 15, "y": 32, "width": 6, "height": 4}, "x11_root": 18, "x11_window": 20,
                  "x11_window_pid": 10, "x11_window_process_start_ticks": 90,
                  "live_instances": instances, "cases": {case: "passed"}, "binary_sha256": hashes,
                  "p95_upper_bound_ns": limit * 1_000_000, "native_samples": []}
        requests, turns, pending = [], [], []
        for index in range(21):
            turn_id = str(uuid.UUID(int=index + 1))
            prompt = f"Synthetic delayed reply {index}"
            if event == "cancel":
                requests.append(json.dumps({"input": [
                    {"role": "user", "content": [{"type": "input_text", "text": prompt}]},
                    {"role": "user", "content": [{"type": "input_text", "text": "fixture envelope"}]},
                ]}).encode())
                entry = {"origin": {"kind": "text", "value": {"host_id": "aether-private"}},
                         "publisher": {"source_id": "aether-private", "host_incarnation": 1},
                         "route": "text_responses", "generated": False, "displayed": False,
                         "interrupted": True, "finished": True, "end": "interrupted"}
                turns.append({"boot_id": "test-boot", "created_at_ms": index + 1, "turn_id": turn_id,
                              "recovered_after_restart": False, "entry": entry})
            if index == 0:  # Initial calibration capture does not count.
                continue
            began = index * 200_000_000
            ended = began + limit * 1_000_000
            sample = {"event_id": f"timing-{index}", "event_ns": began, "pixel_observed_ns": ended,
                      "elapsed_upper_bound_ns": ended - began, "target_ref": "target",
                      "focus_before": 20, "focus_after": 20,
                      "changed_reference_pixels": 24, "matched_target_pixels": 24}
            if event == "cancel":
                sample["cancel"] = {"turn_id": turn_id, "pending_turn_id": turn_id, "displayed_turn_id": turn_id,
                                    "request_index": index, "request_sha256": self.checksum(requests[-1]),
                                    "prompt_sha256": self.checksum(prompt.encode()), "pending_observed_ns": began - 5,
                                    "receipt_read_ns": ended + 5}
                pending.append({"observed_ns": began - 5, "row": {
                    **turns[-1], "entry": {**entry, "interrupted": False, "finished": False, "end": None}}})
            else:
                before = began - 4
                typed = {"task_id": turn_id, "incarnation": str(uuid.UUID(int=index + 100)), "sequence": index}
                reply = {**typed, "status": "created", "saved_draft": True, "live": False, "control": None}
                sample.update(workspace_request_started_ns=began - 8, workspace_inspected=reply.copy(),
                              workspace_fact={**reply, "kind": "workspace_saved_native_draft",
                                              "workspace_id": f'jterm:task:v1:["host","profile","{turn_id}"]',
                                              "acknowledged_ns": ended + 1,
                                              "host_commit": {**typed, "before_ns": before,
                                                              "after_ns": began, "clock": "CLOCK_MONOTONIC"}},
                              fact_available_to_presented_ns=ended - began,
                              durable_to_presented_lower_bound_ns=ended - began,
                              durable_to_presented_upper_bound_ns=ended - before)
            report["native_samples"].append(sample)
        if event == "cancel":
            sidecars = {
                "provider-fixture-requests.jsonl": b"\n".join(requests) + b"\n",
                "dialogue-index.json": json.dumps({"schema": 1, "turns": turns}).encode(),
                "pending-turns.jsonl": "".join(json.dumps(item) + "\n" for item in pending).encode(),
            }
            report["cancel_fixture"] = {"host_id": "aether-private", "host_incarnation": 1, "calibration_requests": 1,
                                        "requests_sha256": self.checksum(sidecars["provider-fixture-requests.jsonl"]),
                                        "dialogue_index_sha256": self.checksum(sidecars["dialogue-index.json"]),
                                        "pending_turns_sha256": self.checksum(sidecars["pending-turns.jsonl"])}
        else:
            commits = [sample["workspace_fact"]["host_commit"] for sample in report["native_samples"]]
            trace = "".join(CANDIDATE["WORKSPACE_COMMIT_PREFIX"] + json.dumps(item) + "\n" for item in commits).encode()
            sidecars = {"workspace.log": trace}
            report.update(fact_clock=CANDIDATE["WORKSPACE_FACT_CLOCK"], workspace_commit_trace_sha256=self.checksum(trace),
                          workspace_peer={"pid": 13, "uid": 1000, "socket_owner_uid": 1000, "proof": "SO_PEERCRED"})
            if load == "compile_output":
                report["workload"].update(started_ns=1, ended_ns=5_000_000_000, output_lines=240)
                sidecars["compile-load.json"] = json.dumps(report["workload"]).encode()
                report["compile_trace_sha256"] = self.checksum(sidecars["compile-load.json"])
        return report, builds, sidecars

    @staticmethod
    def checksum(raw):
        return hashlib.sha256(raw).hexdigest()

    def write_pixels(self, directory, report):
        def png(name, brightness):
            def chunk(kind, data):
                return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
            raw = (b"\x89PNG\r\n\x1a\n"
                   + chunk(b"IHDR", struct.pack(">IIBBBBB", 6, 4, 8, 2, 0, 0, 0))
                   + chunk(b"IDAT", zlib.compress((b"\x00" + bytes([brightness]) * 18) * 4))
                   + chunk(b"IEND", b""))
            (directory / name).write_bytes(raw)
            return {"screenshot": name, "sha256": self.checksum(raw)}
        report["references"] = {"baseline": png("baseline.png", 20), "target": png("target.png", 200)}
        for index, sample in enumerate(report["native_samples"]):
            sample.update(png(f"target-{index}.png", 200))
            closed = png(f"closed-{index}.png", 20)
            sample.update(closed_screenshot=closed["screenshot"], closed_sha256=closed["sha256"])

    def test_cancel_requires_twenty_focused_pixel_samples_from_one_app_instance(self):
        report, _, _ = self.sample_report(self.cancel_case)
        prove = CANDIDATE["proof_for"]
        self.assertEqual(prove(self.cancel_case, report)[0], "passed")
        for label, mutate in (
                ("body frame substitute", lambda row: row.update(scope="native_timing")),
                ("incorrect cancel target", lambda row: row.update(target_control="#eva-status")),
                ("different app XID", lambda row: row["native_samples"][0].update(focus_after=30)),
                ("fewer than twenty", lambda row: row["native_samples"].pop()),
                ("same turn twice", lambda row: row["native_samples"][1]["cancel"].update(
                    {key: row["native_samples"][0]["cancel"][key] for key in
                     ("turn_id", "displayed_turn_id", "pending_turn_id")})),
                ("daemon restart", lambda row: row["live_instances"]["jcompaniond"]["after"].update(start_ticks=500)),
                ("borrowed frame", lambda row: row["native_samples"][0].update(frame={"serial": 35})),
                ("moved crop", lambda row: row["region"].update(x=0))):
            with self.subTest(label=label):
                invalid = deepcopy(report)
                mutate(invalid)
                self.assertEqual(prove(self.cancel_case, invalid), (None, {}))

    @unittest.skipUnless(importlib.util.find_spec("PIL"), "Pillow is needed to decode synthetic PNGs")
    def test_record_and_verify_cancel_bind_raw_fixture_turns_pixels_and_build_profile(self):
        report, builds, sidecars = self.sample_report(self.cancel_case)
        register, verify = CANDIDATE["register_case"], CANDIDATE["verify_case"]
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            incoming = root / "incoming"
            incoming.mkdir()
            source = incoming / "report.json"
            self.write_pixels(incoming, report)
            for name, raw in sidecars.items():
                (incoming / name).write_bytes(raw)
            source.write_text(json.dumps(report))
            with patch.dict(register.__globals__, load_candidate=lambda _: {},
                            verify_build=lambda _, target, _candidate, _variant: builds[target]):
                register(root, self.cancel_case, source)
                accepted = verify(root, self.cancel_case, builds, builds)
                self.assertEqual(accepted["result"], "passed")
                self.assertEqual(len(accepted["screenshots"]), 42)
                self.assertEqual(len(accepted["aether_webkit_sidecars"]), 3)
                daemon = builds["jcompaniond"]
                fixture_receipt = daemon["receipt"]["path"]
                daemon["receipt"]["path"] = "builds/jcompaniond/production/receipt.json"
                self.assertEqual(verify(root, self.cancel_case, builds, builds)["result"], "unaccepted")
                with self.assertRaisesRegex(ValueError, "daemon variant"):
                    register(root, self.cancel_case, source)
                daemon["receipt"]["path"] = fixture_receipt
                dialogue = json.loads(sidecars["dialogue-index.json"])
                dialogue["turns"][1]["entry"]["generated"] = True
                altered = json.dumps(dialogue).encode()
                (incoming / "dialogue-index.json").write_bytes(altered)
                report["cancel_fixture"]["dialogue_index_sha256"] = self.checksum(altered)
                source.write_text(json.dumps(report))
                with self.assertRaisesRegex(ValueError, "sidecars"):
                    register(root, self.cancel_case, source)
                (incoming / "dialogue-index.json").write_bytes(sidecars["dialogue-index.json"])
                report["cancel_fixture"]["dialogue_index_sha256"] = self.checksum(sidecars["dialogue-index.json"])
                pixels = (incoming / "baseline.png").read_bytes()
                (incoming / "target-0.png").write_bytes(pixels)
                report["native_samples"][0]["sha256"] = self.checksum(pixels)
                source.write_text(json.dumps(report))
                with self.assertRaisesRegex(ValueError, "physical pixels"):
                    register(root, self.cancel_case, source)

    def test_workspace_fact_binds_typed_commit_and_clock_under_actual_load(self):
        prove = CANDIDATE["proof_for"]
        for case in (self.idle_case, self.compile_case):
            with self.subTest(case=case):
                report, _, sidecars = self.sample_report(case)
                self.assertEqual(prove(case, report)[0], "passed")
                with tempfile.TemporaryDirectory() as temporary:
                    root = Path(temporary)
                    for name, raw in sidecars.items():
                        (root / name).write_bytes(raw)
                    trace_matches = CANDIDATE["workspace_trace_matches"]
                    self.assertTrue(trace_matches(root / "workspace.log", report))
                    trace = sidecars["workspace.log"].splitlines(keepends=True)
                    forged = b"".join([trace[1], *trace[1:]])
                    (root / "workspace.log").write_bytes(forged)
                    report["workspace_commit_trace_sha256"] = self.checksum(forged)
                    self.assertFalse(trace_matches(root / "workspace.log", report))
                    self.assertTrue(CANDIDATE["aether_webkit_sidecars_match"](root, report))
                    if case == self.compile_case:
                        wrong_load = {**report["workload"], "output_lines": report["workload"]["output_lines"] + 1}
                        altered = json.dumps(wrong_load).encode()
                        (root / "compile-load.json").write_bytes(altered)
                        report["compile_trace_sha256"] = self.checksum(altered)
                        self.assertFalse(CANDIDATE["aether_webkit_sidecars_match"](root, report))
                invalid = deepcopy(report)
                invalid["native_samples"][0]["workspace_fact"]["host_commit"]["after_ns"] -= 1
                self.assertEqual(prove(case, invalid), (None, {}))
                invalid = deepcopy(report)
                invalid["native_samples"][0]["workspace_inspected"]["sequence"] += 1
                self.assertEqual(prove(case, invalid), (None, {}))
                invalid = deepcopy(report)
                invalid["workspace_peer"]["pid"] += 1
                self.assertEqual(prove(case, invalid), (None, {}))
                for sample in report["native_samples"]:
                    sample["pixel_observed_ns"] += 1
                    sample["workspace_fact"]["acknowledged_ns"] += 1
                    for key in ("elapsed_upper_bound_ns", "fact_available_to_presented_ns",
                                "durable_to_presented_lower_bound_ns", "durable_to_presented_upper_bound_ns"):
                        sample[key] += 1
                report["p95_upper_bound_ns"] += 1
                report["cases"][case] = "failed"
                self.assertEqual(prove(case, report)[0], "failed")


class ReleaseGateTests(unittest.TestCase):
    def setUp(self):
        self.manifest = {"dependencies": {"jterm_engine": {"git": CORE, "rev": REVISION}}}
        self.package = {"name": "jterm_engine", "source": f"git+{CORE}.git?rev={REVISION}#{REVISION}"}
        self.lock = {"package": [self.package]}

    def pins(self):
        return GATE["app_core_pins"](self.manifest, self.lock, {"jterm_engine"}, "fixture")

    def test_manifest_and_lock_agree_with_or_without_git_url_suffix(self):
        self.assertEqual(self.pins(), {"jterm_engine": REVISION})

    def test_candidate_and_release_include_every_shared_crate(self):
        root = SCRIPT.resolve().parents[1]
        manifests = [root / "Cargo.toml", *root.glob("crates/*/Cargo.toml"),
                     *root.glob("crates/*/*/Cargo.toml")]
        expected = {
            GATE["tomllib"].loads(path.read_text())["package"]["name"]: str(path.relative_to(root))
            for path in manifests
        }
        self.assertEqual(RUNNER["CORE_MANIFESTS"], expected)
        self.assertEqual(GATE["CORE_PACKAGES"], set(expected))

    def test_transitive_media_and_gtk_helper_share_the_engine_revision(self):
        for name in ("jterm_media", "jterm_pcre_subject"):
            with self.subTest(name=name):
                self.lock["package"] = [self.package, dict(self.package, name="jterm_gtk_view"),
                                        dict(self.package, name=name)]
                self.assertEqual(self.pins()[name], REVISION)
                self.lock["package"][-1]["source"] = self.package["source"].replace(REVISION, "b" * 40)
                with self.assertRaisesRegex(ValueError, "different commits"):
                    self.pins()

    def test_path_dependency_is_refused_even_with_a_matching_git_lock(self):
        self.manifest["dependencies"]["jterm_engine"]["path"] = "../local"
        with self.assertRaisesRegex(ValueError, "manifest dependency disagrees"):
            self.pins()

    def test_unpinned_or_conflicting_lock_entries_are_refused(self):
        self.package.pop("source")
        with self.assertRaisesRegex(ValueError, "one full Git pin"):
            self.pins()
        other = "b" * 40
        self.package["source"] = f"git+{CORE}?rev={REVISION}#{other}"
        with self.assertRaisesRegex(ValueError, "one full Git pin"):
            self.pins()

    def test_capture_uses_explicit_revisions_without_reading_checkout_heads(self):
        commits = {name: REVISION for name in GATE["REPOSITORIES"]}
        arguments = [f"{name}={revision}" for name, revision in commits.items()]
        self.assertEqual(GATE["capture_commits"](Path("nonexistent"), arguments), commits)
        for invalid in ("aether=master", "aether=abcd", f"unknown={REVISION}"):
            with self.subTest(invalid=invalid), self.assertRaisesRegex(ValueError, "REPOSITORY=FULL_SHA"):
                GATE["capture_commits"](Path("nonexistent"), [invalid])
        with self.assertRaisesRegex(ValueError, "specified twice"):
            GATE["capture_commits"](Path("nonexistent"), arguments + arguments[:1])

    def test_null_verification_file_never_captures_current_checkouts(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "release.json"
            path.write_text("null")
            result = subprocess.run(
                [sys.executable, str(SCRIPT), "--verify", str(path)],
                capture_output=True, text=True, timeout=10,
            )
        self.assertEqual(result.returncode, 1)
        self.assertIn("expected a schema 1 family release record", result.stderr)
        self.assertEqual(result.stdout, "")

    def test_eva_lock_retains_multiple_same_version_sources(self):
        url = GATE["COMPANION_URL"]
        other = "b" * 40
        locked = {"package": [
            {"name": "companion-protocol", "version": "0.1.0",
             "source": f"git+{url}?rev={pin}#{pin}"}
            for pin in (REVISION, other)
        ]}
        rows = GATE["inspect_packages"](locked, "aether/src-tauri/Cargo.lock")
        self.assertEqual([row["revision"] for row in rows], [REVISION, other])
        locked["package"].append(locked["package"][0])
        with self.assertRaisesRegex(ValueError, "duplicate Eva package identity"):
            GATE["inspect_packages"](locked, "aether/src-tauri/Cargo.lock")


class PublishedReleaseTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.record = {
            "schema": GATE["RELEASE_SCHEMA"],
            "applications": {},
            "acceptance": {"scope": "recorded runs are not replayed",
                           "native_product_matrix": {"status": "passed"}},
        }
        core_dir = self.init_repo("jterm_core")
        for path in ("Cargo.lock", "crates/jterm_engine/Cargo.lock"):
            self.write(core_dir, path, "version = 4\n")
        core, tree = self.commit(core_dir)
        self.record["shared_core"] = {
            "repository": "beamiter/jterm_core",
            "release_source_commit": core,
            "tree": tree,
            "validated_source_commit": core,
        }
        for name, locks in GATE["APP_LOCKS"].items():
            repo = self.init_repo(name)
            for path, packages in locks.items():
                manifest = Path(path).with_name("Cargo.toml")
                self.write(repo, manifest, "[dependencies]\n" + "".join(
                    f'{pkg} = {{ git = "{CORE}", rev = "{core}" }}\n'
                    for pkg in sorted(packages)
                ))
                self.write(repo, path, "version = 4\n" + "".join(
                    f'\n[[package]]\nname = "{pkg}"\nversion = "0.1.0"\n'
                    f'source = "git+{CORE}?rev={core}#{core}"\n'
                    for pkg in sorted(packages)
                ))
            release, tree = self.commit(repo)
            self.record["applications"][name] = {
                "repository": f"beamiter/{name}",
                "release_commit": release,
                "tree": tree,
                "validated_source_commit": "0" * 40,
                "core_pin": core,
            }

    def init_repo(self, name):
        repo = self.root / name
        repo.mkdir()
        self.git(repo, "init", "-q", "--object-format=sha1")
        return repo

    def git(self, repo, *args):
        return GATE["git"](repo, *args).decode().strip()

    def write(self, repo, path, data):
        path = repo / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(data)

    def commit(self, repo):
        self.git(repo, "add", ".")
        self.git(repo, "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                 "-c", "commit.gpgsign=false", "commit", "-qm", "test release")
        return self.git(repo, "rev-parse", "HEAD"), self.git(repo, "rev-parse", "HEAD^{tree}")

    def cli(self, record, *extra):
        manifest = self.root / "release.json"
        manifest.write_text(json.dumps(record))
        return subprocess.run(
            [sys.executable, str(SCRIPT), "--root", str(self.root), "--verify", str(manifest), *extra],
            capture_output=True, text=True, timeout=15,
        )

    def test_published_cli_verifies_immutable_inputs_without_asserting_native_pass(self):
        # The checker must read the recorded revision, not the live checkout.
        self.write(self.root / "forge", "Cargo.lock", "not TOML\n")
        self.commit(self.root / "forge")
        result = self.cli(self.record, "--require-common-core")
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads(result.stdout)
        self.assertEqual(report["verification_scope"], "git_source_and_production_locks_only")
        self.assertEqual(report["production_lockfiles_verified"], 7)
        self.assertIs(report["recorded_acceptance_verified"], False)
        self.assertEqual(report["common_core_mismatches"], {})
        self.assertEqual(report["repositories"]["forge"]["validated_source_relation"],
                         {"availability": "not_available_locally"})
        self.assertTrue(report["repositories"]["jterm_core"]["validated_source_relation"]
                        ["equals_published_tree"])

    def test_published_cli_rejects_wrong_tree_wrong_claimed_pin_and_missing_app(self):
        for expected, change in (
            ("published tree differs", lambda c: c["applications"]["forge"].update(tree="b" * 40)),
            ("recorded app pin differs", lambda c: c["applications"]["forge"].update(core_pin="b" * 40)),
            ("must name all five", lambda c: c["applications"].pop("frost")),
        ):
            with self.subTest(expected=expected):
                case = deepcopy(self.record)
                change(case)
                result = self.cli(case)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, "")
                self.assertIn(expected, result.stderr)

    def test_rejects_consistent_manifest_and_lock_pinning_the_wrong_commit(self):
        case = deepcopy(self.record)
        other = "b" * 40
        repo = self.root / "forge"
        for path in ("Cargo.toml", "Cargo.lock"):
            disk = repo / path
            disk.write_text(disk.read_text().replace(case["shared_core"]["release_source_commit"], other))
        commit, tree = self.commit(repo)
        case["applications"]["forge"].update(release_commit=commit, tree=tree)
        result = self.cli(case)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("published locks disagree with the shared core: forge/Cargo.lock", result.stderr)

    def test_legacy_snapshot_verifies_exactly_as_before(self):
        old = GATE["snapshot"](self.root)
        result = self.cli(old, "--require-common-core")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout), old)


if __name__ == "__main__":
    unittest.main()
