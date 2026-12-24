#!/usr/bin/env python3
"""Versioned xterm398 differential evidence; frontend acceptance is never inferred.

Default gate=full rejects any mismatch, blocked or unexecuted frontend layer.
gate=capture is an explicit diagnostic CI gate: complete independent oracle and
valid executed adapters, while known/unknown compatibility differences remain
visible in matrix.json. It does NOT mean the five applications are accepted.
"""
from __future__ import annotations

import argparse
from collections import Counter
from datetime import datetime, timezone
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import unicodedata
import tarfile
import tomllib

HERE = Path(__file__).resolve().parent
CORE = HERE.parents[2]
APPS = ("anvil", "forge", "ember", "frost", "aether")
SHA = re.compile(r"[0-9a-f]{40}")
sys.dont_write_bytecode = True


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def canonical(data):
    return json.dumps(data, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()


def save(path, data):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")


def git(root, *args):
    return subprocess.check_output(["git", "-C", str(root), *args], text=True).strip()


def dependency_tables(data):
    for key, value in data.items():
        if key in ("dependencies", "dev-dependencies", "build-dependencies"):
            yield value
        elif isinstance(value, dict):
            yield from dependency_tables(value)


def inventory(family, lock, allow_current=False):
    require(lock.get("schema_version") == 1 and set(lock["frontends"]) == set(APPS), "invalid frontend lock")
    records = {}
    for app in APPS:
        root = family / app
        try:
            commit = git(root, "rev-parse", "HEAD")
            expected = lock["frontends"][app]["commit"]
            require(SHA.fullmatch(expected), f"{app}: expected full SHA")
            require(allow_current or commit == expected, f"{app}: checkout {commit} != locked {expected}")
            require(not git(root, "status", "--porcelain", "--untracked-files=no"), f"{app}: dirty tracked sources")
            manifests = ["Cargo.toml"] if app != "aether" else ["session/Cargo.toml", "bridge/Cargo.toml", "src-tauri/Cargo.toml"]
            evidence, declared, resolved, versions, defaults = {}, [], [], {}, {}
            for name in manifests:
                raw = (root / name).read_bytes()
                manifest = tomllib.loads(raw.decode())
                evidence[name] = digest(raw)
                defaults[name] = manifest.get("features", {}).get("default", [])
                for table in dependency_tables(manifest):
                    for crate, value in table.items():
                        if crate.startswith("jterm_") and isinstance(value, dict) and "git" in value:
                            rev = value.get("rev", "")
                            require(SHA.fullmatch(rev), f"{app}/{name}/{crate}: mutable core source")
                            require(value["git"].removesuffix(".git") == "https://github.com/beamiter/jterm_core", f"{app}: unexpected core repository")
                            declared.append({"manifest": name, "crate": crate, "revision": rev, "git": value["git"], "version": value.get("version")})
                lockname = str(Path(name).with_name("Cargo.lock"))
                raw = (root / lockname).read_bytes()
                evidence[lockname] = digest(raw)
                packages = tomllib.loads(raw.decode())["package"]
                for declaration in (item for item in declared if item["manifest"] == name):
                    matches = [package for package in packages if package["name"] == declaration["crate"] and package.get("source", "").split("?", 1)[0].removeprefix("git+").removesuffix(".git") == "https://github.com/beamiter/jterm_core" and package["source"].rsplit("#", 1)[-1] == declaration["revision"]]
                    require(len(matches) == 1, f"{app}: declared {declaration['crate']} has no unique matching lock source")
                    require(declaration["version"] in (None, matches[0]["version"]), f"{app}: declared and locked core crate versions differ")
                for package in packages:
                    if package["name"].startswith("jterm_") and "jterm_core" in package.get("source", ""):
                        source = package["source"]
                        revision = source.rsplit("#", 1)[-1]
                        require(SHA.fullmatch(revision), f"{app}: incomplete lock source")
                        resolved.append({"lockfile": lockname, "crate": package["name"], "version": package["version"], "source": source, "revision": revision})
                    if package["name"] in {"gtk4", "relm4", "egui", "iced", "wgpu", "tauri", "unicode-width", "unicode-normalization", "unicode-segmentation", "vte4"}:
                        versions.setdefault(package["name"], set()).add(package["version"])
            pins = {d["revision"] for d in declared}
            require(len(pins) == 1 and pins == {d["revision"] for d in resolved}, f"{app}: manifest/lock core pins disagree")
            if app in ("anvil", "forge"):
                sources = ["build.rs", "src/shared_terminal.rs" if app == "anvil" else "src/ui/shared_terminal.rs"]
                require("shared-terminal" in defaults["Cargo.toml"], f"{app}: shared backend is no longer default")
                require("TerminalPane" in (root / sources[-1]).read_text(), f"{app}: unknown production adapter")
                backend, profile = "jterm_engine::terminal::Terminal + jterm_gtk_view::TerminalPane", "Hosted primary reflow"
            elif app in ("ember", "frost"):
                sources = ["src/terminal/state.rs"] if app == "ember" else ["src/terminal.rs"]
                content = (root / sources[0]).read_text()
                require("NativeTerminal" in content and "SelectionCopy::new" in content, f"{app}: unknown native path")
                backend = "jterm_engine::native_terminal::NativeTerminal"
                profile = "Ember; scalar SelectionCopy Trim" if app == "ember" else "FrostLegacy; scalar SelectionCopy Preserve"
            else:
                sources = ["session/src/terminal.rs", "bridge/src/live.rs", "web/terminal-selection.js"]
                require("installTerminalSelection" in (root / sources[-1]).read_text(), "aether: unknown selection adapter")
                backend, profile = "jterm_engine::terminal::Terminal + production JS pointer selection", "Hosted physical resize with history preservation"
            for name in sources:
                if (root / name).is_file():
                    evidence[name] = digest((root / name).read_bytes())
            records[app] = {"status": "verified", "commit": commit, "locked_commit": expected,
                "backend": backend, "profile": profile, "core_revision": pins.pop(),
                "manifest_dependencies": declared, "resolved_dependencies": resolved,
                "related_versions": {key: sorted(value) for key, value in versions.items()},
                "default_features": defaults, "evidence_sha256": evidence,
                "scope": "source and lockfile verification; not a launched application"}
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            records[app] = {"status": "blocked", "reason": str(error)}
    return {"schema_version": 1, "frontends": records}


def validate_corpus(data):
    from native_frontend import validate_corpus as validate_native
    validate_native(data)
    require({c for case in data["cases"] for c in case["categories"]} >= set(data["required_categories"]), "coverage category missing")
    for case in data["cases"]:
        require(re.fullmatch(r"[A-Za-z0-9_.-]+", case["id"]), "unsafe case identifier")
        require(case["comparison"] in {"xterm398", "reflow-policy"}, "unknown comparison contract")
        if case["comparison"] == "reflow-policy":
            require(isinstance(case.get("reflow_contract", {}).get("logical_utf8"), str) and isinstance(case["reflow_contract"].get("selection_utf8"), str), "missing independent reflow invariants")
    return data


def log_run(command, logfile, *, cwd=None, input_text=None, timeout=300, env=None):
    result = subprocess.run(command, cwd=cwd, env=env, input=input_text, text=True,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout)
    Path(logfile).write_text("COMMAND " + json.dumps(command) + "\nSTDOUT\n" + result.stdout + "\nSTDERR\n" + result.stderr)
    return result


def snapshot(core, revision, directory):
    require(SHA.fullmatch(revision), "expected immutable engine revision")
    directory.mkdir(parents=True)
    data = subprocess.check_output(["git", "-C", str(core), "archive", revision, "crates/jterm_engine", "crates/jterm_gtk_view/src/view.rs"])
    with tarfile.open(fileobj=io.BytesIO(data)) as archive:
        archive.extractall(directory, filter="data")
    return directory


def engine_build_identity(revision, closure, production_host=None):
    from dependency_closure import CANDIDATE_LOCK
    scope = "-candidate-lock" if closure["lock_source"] == CANDIDATE_LOCK else ""
    host = ("-host-" + production_host["app"] + "-" + production_host["commit"][:12]
            if production_host is not None else "")
    return revision + "-" + closure["sha256"][:12] + scope + host


def build_hosted(core, revision, closure, build, cargo, rustc, production_host=None):
    from dependency_closure import CANDIDATE_LOCK, apply_engine_closure, verify_standalone_engine_lock
    identity = engine_build_identity(revision, closure, production_host)
    root = snapshot(core, revision, build / identity)
    engine = root / "crates/jterm_engine"
    target = root / "target"
    logfile = build.parent / f"build-{identity}.log"
    if production_host is not None:
        from production_hosted import build_locked_engine, link_probe
        rlib, directories, closure_receipt = build_locked_engine(
            production_host["root"], production_host["commit"], revision, closure,
            engine, target, cargo, rustc, logfile)
        expected_lock = closure_receipt["lock_sha256"]
    else:
        if closure["lock_source"] == CANDIDATE_LOCK:
            closure_receipt = verify_standalone_engine_lock(engine, closure)
        else:
            closure_receipt = apply_engine_closure(engine, closure)
        expected_lock = digest((engine / "Cargo.lock").read_bytes())
    save(build.parent / f"dependencies-{identity}.json", closure_receipt)
    source = (engine / "src/frame.rs").read_text()
    suffix = "pub fn synthetic_copy_suffix_start(" in source
    # Cargo owns transitive artifact lookup. Newer Cargo versions can place
    # registry artifacts below debug/build/*/out instead of debug/deps; a
    # handcrafted rustc -L silently assumes an obsolete layout (CI E0463).
    # Add only a dev example in this private immutable-source snapshot.
    example = engine / "examples/family_copy_probe.rs"
    require(not example.exists(), "probe example would replace production source")
    example.parent.mkdir(exist_ok=True)
    from gtk_copy_adapter import Blocked, hosted_projection
    probe = (HERE / "hosted_probe.rs").read_text()
    projection_sha = None
    projection_error = None
    try:
        probe, projection_sha = hosted_projection((root / "crates/jterm_gtk_view/src/view.rs").read_text(), probe)
    except Blocked as error:
        # An unrelated frontend can still use the real engine; its GTK
        # adapter will independently block the unreviewed source shape.
        projection_error = str(error)
    example.write_text(probe)
    if production_host is not None:
        binary = link_probe(rustc, example, root / "family_copy_probe", rlib,
                            directories, suffix, logfile)
        require(digest((production_host["root"] / "Cargo.lock").read_bytes()) == expected_lock,
                "pinned host lock changed during probe compilation")
    else:
        command = [cargo, "rustc", "--locked", "--manifest-path", str(engine / "Cargo.toml"), "--target-dir", str(target),
                   "--example", "family_copy_probe", "--message-format=json"]
        if suffix:
            command.extend(["--", "--cfg", "copy_suffix"])
        result = log_run(command, logfile, timeout=300, env=dict(os.environ, RUSTC=rustc))
        require(result.returncode == 0, f"locked engine/probe compilation failed for {revision}; see build log")
        require(digest((engine / "Cargo.lock").read_bytes()) == expected_lock, "isolated locked dependency graph changed during compilation")
        artifacts = [json.loads(line) for line in result.stdout.splitlines()]
        binaries = [entry["executable"] for entry in artifacts if entry.get("reason") == "compiler-artifact" and entry.get("target", {}).get("name") == "family_copy_probe" and entry.get("executable")]
        require(len(binaries) == 1 and Path(binaries[0]).is_file(), "Cargo did not identify exactly one probe executable")
        binary = Path(binaries[0])
    sources = {str(path.relative_to(engine)): digest(path.read_bytes()) for path in sorted((engine / "src").rglob("*.rs"))}
    return {"root": root, "binary": binary, "revision": revision, "source_sha256": digest(canonical(sources)),
            "lock_sha256": expected_lock, "dependency_closure_sha256": closure["sha256"], "dependency_scope": closure_receipt["scope"], "dependency_lock_source": closure_receipt["lock_source"], "copy_suffix_capability": suffix,
            "gtk_projection_source_sha256": projection_sha, "gtk_projection_error": projection_error,
            "probe_source_sha256": digest(probe.encode()), "host_feature_sha256": closure_receipt.get("feature_sha256")}


def wire(corpus, profile, fragmentation):
    lines = []
    for case in corpus["cases"]:
        start, end = case["selection"]["start"], case["selection"]["end"]
        parts = [case["id"], case["rows"], case["cols"], profile, fragmentation, *start, *end]
        for operation in case["operations"]:
            if "write" in operation:
                parts.append("W" + operation["write"].encode().hex())
            else:
                parts.append("R" + "x".join(map(str, operation["resize"])))
        lines.append(" ".join(map(str, parts)))
    return "\n".join(lines) + "\n"


def observed_hosted(build, corpus, profile, fragmentation, output):
    result = log_run([str(build["binary"])], output.with_suffix(".log"), input_text=wire(corpus, profile, fragmentation))
    require(result.returncode == 0, "Hosted probe failed")
    rows = [json.loads(line) for line in result.stdout.splitlines()]
    require([r["id"] for r in rows] == [c["id"] for c in corpus["cases"]], "Hosted probe omitted/duplicated/reordered cases")
    for row in rows:
        row.update(core_revision=build["revision"], engine_source_sha256=build["source_sha256"], frame_scope="real Hosted engine; no native UI")
        if build.get("gtk_projection_source_sha256") is not None:
            row["gtk_projection_source_sha256"] = build["gtk_projection_source_sha256"]
        if build.get("probe_source_sha256") is not None:
            row["hosted_probe_source_sha256"] = build["probe_source_sha256"]
        reply = bytes.fromhex(row["cpr_hex"])
        match = re.fullmatch(rb"\x1b\[(\d+);(\d+)R", reply)
        require(match is not None, "invalid cursor-position receipt")
        row["cpr"] = list(map(int, match.groups()))
        row["geometry"] = {"rows": len(row["frame"]["rows"]), "cols": row["frame"]["cols"]}
    output.write_text("".join(json.dumps(row, ensure_ascii=False) + "\n" for row in rows))
    return rows


def compare(case, expected, actual, *, reflow=False, retained=None):
    if not expected or expected.get("status") != "observed":
        return {"status": "blocked", "reason": "independent xterm398 receipt unavailable"}
    if not actual or actual.get("status") != "observed":
        return {"status": "blocked", "reason": (actual or {}).get("reason", (actual or {}).get("error", "adapter observation unavailable"))}
    want, got = expected["copy_hex"], actual["copy_hex"]
    want_bytes, got_bytes = bytes.fromhex(want), bytes.fromhex(got)
    details = {"oracle_copy_hex": want, "actual_copy_hex": got, "raw_equal": want == got}
    if reflow and case["comparison"] == "reflow-policy":
        contract = case["reflow_contract"]
        invariant = retained == contract["logical_utf8"].encode().hex()
        selected = got == contract["selection_utf8"].encode().hex()
        return {**details, "status": "policy_difference" if invariant and selected else "mismatch", "invariant_pass": invariant, "selection_invariant_pass": selected,
                "invariant": contract, "retained_hex": retained,
                "reason": "xterm physical resize and product logical reflow are separate contracts"}
    cpr_equal = actual["cpr"] == expected["cpr"] if "cpr" in actual else None
    geometry_equal = actual["geometry"] == expected["geometry"] if "geometry" in actual else None
    if want != got and cpr_equal is True and geometry_equal is True:
        # Triage annotation only. Keep raw byte comparison, the mismatch
        # status and all compatibility gates exactly as before.
        try:
            want_text, got_text = want_bytes.decode("utf-8"), got_bytes.decode("utf-8")
        except UnicodeDecodeError:
            pass
        else:
            if unicodedata.normalize("NFC", want_text) == unicodedata.normalize("NFC", got_text):
                details["byte_difference_kind"] = "canonical_unicode"
    return {**details, "status": "pass" if want == got and cpr_equal is not False and geometry_equal is not False else "mismatch",
            "cpr_equal": cpr_equal, "geometry_equal": geometry_equal,
            "checked_fields": ["copy_bytes"] + (["cpr"] if cpr_equal is not None else []) + (["geometry"] if geometry_equal is not None else []),
            "oracle_cpr": expected["cpr"], "actual_cpr": actual.get("cpr")}


def oracle_receipts(args, corpus, output):
    receipts = {}
    for fragmentation in args.fragmentation:
        try:
            if args.oracle == "live":
                from xterm_oracle import capture
                report = capture(corpus, output / ("oracle-" + fragmentation), xterm=args.xterm, fragmentation=fragmentation)
            elif args.oracle == "recorded":
                require(args.oracle_dir is not None, "--oracle-dir required for recorded mode")
                report = json.loads((args.oracle_dir / ("oracle-" + fragmentation) / "oracle.json").read_bytes())
                require(report["corpus_sha256"] == digest(canonical(corpus)), "recorded oracle corpus hash mismatch")
                require(report["oracle"]["version"] == "XTerm(398)" and report["fragmentation"] == fragmentation, "recorded oracle identity mismatch")
                save(output / ("oracle-" + fragmentation) / "oracle.json", report)
            else:
                raise ValueError("live oracle explicitly not requested; no differential PASS is possible")
            require([r["id"] for r in report["records"]] == [c["id"] for c in corpus["cases"]], "oracle omitted/reordered/duplicated cases")
            require(report.get("schema_version") == 1 and report.get("fragmentation") == fragmentation, "invalid oracle schema or input delivery identity")
            require(report["oracle"]["version"] == "XTerm(398)", "wrong reference terminal version")
            require(report["corpus_sha256"] == digest(canonical(corpus)), "oracle corpus identity mismatch")
            for record, case in zip(report["records"], corpus["cases"], strict=True):
                require(record.get("status") in {"observed", "error"}, "invalid oracle record status")
                if record["status"] != "observed":
                    continue
                require(record.get("fragmentation") == fragmentation and record.get("selection") == case["selection"], "oracle operation or selection identity mismatch")
                require(isinstance(record.get("copy_hex"), str), "missing oracle copy bytes")
                bytes.fromhex(record["copy_hex"])
                require(isinstance(record.get("cpr"), list) and len(record["cpr"]) == 2 and all(type(x) is int and x > 0 for x in record["cpr"]), "invalid oracle cursor receipt")
                rows, cols = case["rows"], case["cols"]
                for operation in case["operations"]:
                    if "resize" in operation:
                        rows, cols = operation["resize"]
                require(record.get("geometry") == {"rows": rows, "cols": cols}, "oracle did not reach requested geometry")
        except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as error:
            report = {"schema_version": 1, "fragmentation": fragmentation, "status": "blocked", "reason": str(error), "records": []}
            save(output / ("oracle-" + fragmentation) / "blocked.json", report)
        receipts[fragmentation] = report
    return receipts


def production_host_for(args, app, info, phase):
    if app in ("anvil", "forge") and phase == "production":
        return {"app": app, "root": args.family / app, "commit": info["commit"]}
    return None


def run(args):
    corpus = validate_corpus(json.loads(args.corpus.read_bytes()))
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    save(output / "corpus.json", corpus)
    lock = json.loads(args.frontend_lock.read_bytes())
    save(output / "frontends.lock.json", lock)
    inv = inventory(args.family, lock, args.allow_current_frontends)
    save(output / "inventory.json", inv)
    from dependency_closure import engine_closure, standalone_engine_closure
    from native_frontend import validate_recorded_report
    closures = {}
    for app in ("anvil", "forge", "aether"):
        if inv["frontends"][app]["status"] != "verified":
            continue
        try:
            filename = "session/Cargo.lock" if app == "aether" else "Cargo.lock"
            closures[app] = engine_closure(args.family / app / filename)
            inv["frontends"][app]["engine_dependency_closure_sha256"] = closures[app]["sha256"]
        except (OSError, ValueError) as error:
            inv["frontends"][app].update(status="blocked", reason="unresolved engine dependency graph: " + str(error))
    save(output / "inventory.json", inv)
    revision = git(args.core, "rev-parse", "HEAD")
    require(not git(args.core, "status", "--porcelain", "--untracked-files=no", "--", "crates/jterm_engine", "crates/jterm_gtk_view/src/view.rs"), "candidate production engine/view source is dirty; commit it before attributing results")
    candidate_lock = subprocess.check_output([
        "git", "-C", str(args.core), "show", f"{revision}:crates/jterm_engine/Cargo.lock",
    ])
    candidate_closure = standalone_engine_closure(candidate_lock, revision)
    inv["candidate_engine_lock"] = {
        "revision": revision,
        "closure_sha256": candidate_closure["sha256"],
        "lock_sha256": candidate_closure["candidate_lock_sha256"],
        "lock_source": candidate_closure["lock_source"],
    }
    save(output / "inventory.json", inv)
    oracle = oracle_receipts(args, corpus, output)
    builds, frames, adapter_runs, rows, failed_builds = {}, {}, {}, [], {}
    cargo = shutil.which(args.cargo)
    rustc = shutil.which(args.rustc)
    for app in ("anvil", "forge", "aether"):
        info = inv["frontends"][app]
        if info["status"] != "verified":
            continue
        for phase, rev in (("production", info["core_revision"]), ("candidate", revision)):
            for fragmentation in args.fragmentation:
                profile = "aether" if app == "aether" else "reflow"
                closure = closures[app] if phase == "production" else candidate_closure
                production_host = production_host_for(args, app, info, phase)
                build_id = engine_build_identity(rev, closure, production_host)
                key = f"{build_id}-{profile}-{fragmentation}"
                adapterkey = key + ("-aether" if app == "aether" else "-gtk")
                if adapterkey in adapter_runs:
                    continue
                try:
                    require(cargo and rustc, "Cargo/rustc unavailable")
                    require(build_id not in failed_builds, failed_builds.get(build_id))
                    if build_id not in builds:
                        try:
                            builds[build_id] = build_hosted(args.core, rev, closure, output / "build", cargo, rustc, production_host)
                        except (OSError, ValueError, subprocess.SubprocessError) as error:
                            failed_builds[build_id] = str(error)
                            raise
                    build = builds[build_id]
                    if key not in frames:
                        frames[key] = observed_hosted(build, corpus, profile, fragmentation, output / f"frames-{key}.jsonl")
                    request = "".join(json.dumps(row, ensure_ascii=False) + "\n" for row in frames[key])
                    if app == "aether":
                        command = [args.node, str(HERE / "aether_adapter.mjs"), "--aether-checkout", str(args.family / app)]
                        result = log_run(command, output / f"adapter-{adapterkey}.log", input_text=request)
                        observations = [json.loads(line) for line in result.stdout.splitlines()]
                    else:
                        command = [sys.executable, str(HERE / "gtk_copy_adapter.py"), "--core", str(args.core), "--revision", rev,
                                   "--input", str(output / f"frames-{key}.jsonl"), "--output", str(output / f"gtk-{adapterkey}.json"), "--rustc", rustc]
                        result = log_run(command, output / f"adapter-{adapterkey}.log")
                        observations = [json.loads(line) for line in (output / f"gtk-{adapterkey}.json").read_text().splitlines()]
                    require(result.returncode == 0, "selection adapter process failed; residual observations are diagnostic only")
                    require([r["id"] for r in observations] == [c["id"] for c in corpus["cases"]], "selection adapter omitted/reordered/duplicated cases")
                    for observation, frame in zip(observations, frames[key], strict=True):
                        observation.update(cpr=frame["cpr"], geometry=frame["geometry"], retained_hex=frame["retained_hex"])
                    adapter_runs[adapterkey] = {"status": "observed", "records": observations, "scope": "production-js-copy" if app == "aether" else "production-gtk-copy-function", "engine_revision": rev, "profile": profile,
                        "engine_source_sha256": build["source_sha256"], "engine_lock_sha256": build["lock_sha256"], "dependency_closure_sha256": build["dependency_closure_sha256"], "dependency_scope": build["dependency_scope"], "dependency_lock_source": build["dependency_lock_source"], "copy_suffix_capability": build["copy_suffix_capability"],
                        "gtk_projection_source_sha256": build.get("gtk_projection_source_sha256"),
                        "hosted_probe_source_sha256": build.get("probe_source_sha256"),
                        "host_feature_sha256": build.get("host_feature_sha256")}
                except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
                    adapter_runs[adapterkey] = {"status": "blocked", "reason": str(error), "records": []}
                save(output / f"observations-{adapterkey}.json", adapter_runs[adapterkey])
    for app in APPS:
        info = inv["frontends"][app]
        phases = ("production", "candidate") if app in ("anvil", "forge", "aether") else ("production",)
        for phase in phases:
            for fragmentation in args.fragmentation:
                rev = info.get("core_revision") if phase == "production" else revision
                if app in ("anvil", "forge", "aether"):
                    profile = "aether" if app == "aether" else "reflow"
                    closure = closures.get(app) if phase == "production" else candidate_closure
                    production_host = production_host_for(args, app, info, phase) if info["status"] == "verified" else None
                    build_id = engine_build_identity(rev, closure, production_host) if closure is not None else f"{rev}-unavailable"
                    run_id = f"{build_id}-{profile}-{fragmentation}" + ("-aether" if app == "aether" else "-gtk")
                    observation = adapter_runs.get(run_id, {"status": "blocked", "reason": info.get("reason", "unavailable"), "records": []})
                else:
                    run_id = f"{app}-{fragmentation}"
                    if args.native in ("run", "recorded") and info["status"] == "verified":
                        if args.native == "run":
                            command = [sys.executable, str(HERE / "native_frontend.py"), "--frontend", app, "--checkout", str(args.family / app), "--corpus", str(args.corpus), "--output", str(output / f"native-{run_id}.json"), "--fragmentation", fragmentation, "--cargo", args.cargo]
                            log_run(command, output / f"native-{run_id}.log", timeout=1000)
                            native = json.loads((output / f"native-{run_id}.json").read_bytes())
                        else:
                            require(args.native_dir is not None, "--native-dir required for recorded native mode")
                            native = json.loads((args.native_dir / f"native-{run_id}.json").read_bytes())
                            require(native["corpus_sha256"] == digest(args.corpus.read_bytes()), "native corpus hash mismatch")
                            require(native["source"]["commit"] == info["commit"] and not native["source"]["dirty"], "native source identity mismatch")
                            require(native["probe_sha256"] == digest((HERE / "native_probe.rs").read_bytes()), "native probe identity mismatch")
                            require(native["fragmentation"] == fragmentation and native["frontend"] == app and native["mode"] == "published-locked", "native mode or identity mismatch")
                            for filename, expected_digest in native["source"]["files_sha256"].items():
                                require(digest((args.family / app / filename).read_bytes()) == expected_digest, "native lock/manifest mismatch")
                            require([record["id"] for record in native["results"]] == [case["id"] for case in corpus["cases"]], "native case coverage mismatch")
                            require(native.get("executed_exactly_one_test") and native.get("private_manifest_and_lock_unchanged"), "native probe or lock verification incomplete")
                            save(output / f"native-{run_id}.json", native)
                        validate_recorded_report(native, corpus, app, fragmentation)
                        observation = {**native, "records": native["results"] if native["status"] == "observed" else []}
                        for record in observation["records"]:
                            record["geometry"] = {"rows": record["rows"], "cols": record["cols"]}
                    else:
                        observation = {"status": "not_run", "reason": "native frontend compilation explicitly skipped" if args.native == "skip" else info.get("reason"), "records": []}
                    adapter_runs[run_id] = observation
                observed = {r["id"]: r for r in observation["records"]}
                expected = {r["id"]: r for r in oracle[fragmentation]["records"]}
                for case in corpus["cases"]:
                    actual = observed.get(case["id"], {"status": observation["status"], "reason": observation.get("reason")})
                    result = compare(case, expected.get(case["id"]), actual, reflow=app in ("anvil", "forge"), retained=actual.get("retained_hex"))
                    rows.append({"frontend": app, "frontend_commit": info.get("commit"), "phase": phase, "core_revision": rev,
                        "case": case["id"], "categories": case["categories"], "fragmentation": fragmentation,
                        "scope": observation.get("scope", "native frontend TerminalState"), "observation_run_id": run_id,
                        "dependency_closure_sha256": observation.get("dependency_closure_sha256"),
                        "host_feature_sha256": observation.get("host_feature_sha256"),
                        "shared_backend_run": app in ("anvil", "forge") and phase == "candidate", **result})
    fragmentation_rows = []
    if set(args.fragmentation) == {"whole", "byte"}:
        for key, observation in adapter_runs.items():
            if "-whole" not in key:
                continue
            other = adapter_runs.get(key.replace("-whole", "-byte"), {})
            before, after = observation.get("records", []), other.get("records", [])
            valid = len(before) == len(after) == len(corpus["cases"]) and all(a.get("status") == b.get("status") == "observed" and all(a.get(field) == b.get(field) for field in ("copy_hex", "cpr", "geometry", "retained_hex", "cursor", "pending_wrap", "grid_text", "history_rows", "row_wrapped", "screen")) for a, b in zip(before, after, strict=False))
            fragmentation_rows.append({"run": key, "status": "pass" if valid else "blocked" if not before or not after else "mismatch", "scope": "same implementation whole/byte delivery invariant; not independent oracle"})
        for key, before in frames.items():
            if not key.endswith("-whole"):
                continue
            after = frames.get(key.removesuffix("-whole") + "-byte", [])
            valid = len(before) == len(after) == len(corpus["cases"]) and all(a["frame"] == b["frame"] for a, b in zip(before, after, strict=False))
            fragmentation_rows.append({"run": key, "status": "pass" if valid else "mismatch", "scope": "whole/byte immutable engine frame invariant"})
    summary = dict(Counter(row["status"] for row in rows))
    complete_oracle = all(len(report["records"]) == len(corpus["cases"]) and all(r["status"] == "observed" for r in report["records"]) for report in oracle.values())
    required_runs = [run for key, run in adapter_runs.items() if args.native != "skip" or not key.startswith(("ember-", "frost-"))]
    complete_adapters = bool(required_runs) and all(r["status"] == "observed" and all(x["status"] == "observed" for x in r["records"]) for r in required_runs)
    inventory_ok = all(row["status"] == "verified" for row in inv["frontends"].values())
    ui_layers = {app: {"status": "not_run", "scope": "launched application selection, focus, PTY delivery, native clipboard", "reason": "separate native GUI gate; neither a function adapter nor TerminalState proves this layer"} for app in APPS}
    semantic_ok = bool(rows) and all(row["status"] in ("pass", "policy_difference") for row in rows if row["phase"] == "production")
    fragmentation_ok = all(row["status"] == "pass" for row in fragmentation_rows)
    fragmentation_complete = set(args.fragmentation) == {"whole", "byte"}
    semantic_ok = semantic_ok and complete_oracle and complete_adapters and inventory_ok and fragmentation_ok and fragmentation_complete
    capture_fragmentation_ok = all(row["status"] == "pass" for row in fragmentation_rows if args.native != "skip" or not row["run"].startswith(("ember-", "frost-")))
    matrix = {"schema_version": 1, "created_utc": datetime.now(timezone.utc).isoformat(), "core_revision": revision,
        "corpus_sha256": digest(canonical(corpus)), "case_count": len(corpus["cases"]), "summary": summary,
        "required_categories": corpus["required_categories"], "frontends": inv["frontends"], "results": rows,
        "fragmentation_invariants": fragmentation_rows, "native_ui_layers": ui_layers,
        "fragmentation_complete": fragmentation_complete,
        "all_frontends_accepted": False, "semantics_accepted": semantic_ok, "ci_gate": args.gate,
        "ci_gate_scope": {"capture": "complete oracle capture and executed adapters, not compatibility or GUI acceptance", "semantics": "all production semantic paths and fragmentation, not native UI", "full": "all production semantic and native UI layers"}[args.gate],
        "oracle_complete": complete_oracle, "adapters_complete": complete_adapters,
        "provenance": {"frontend_lock_sha256": digest(args.frontend_lock.read_bytes()), "probe_sha256": digest((HERE / "hosted_probe.rs").read_bytes()), "runner_sha256": digest(Path(__file__).read_bytes()), "python": sys.version, "rustc": subprocess.check_output([rustc, "--version"], text=True).strip() if rustc else None}}
    save(output / "matrix.json", matrix)
    print(json.dumps({key: matrix[key] for key in ("case_count", "summary", "oracle_complete", "adapters_complete", "all_frontends_accepted", "ci_gate")}), flush=True)
    if args.gate == "capture" and complete_oracle and complete_adapters and inventory_ok and capture_fragmentation_ok:
        return 0
    if args.gate == "semantics" and complete_oracle and complete_adapters and inventory_ok and fragmentation_ok and semantic_ok:
        return 0
    return 1 if any(row["status"] == "mismatch" for row in rows) else 2


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--family", type=Path, required=True)
    parser.add_argument("--core", type=Path, default=CORE)
    parser.add_argument("--corpus", type=Path, default=HERE / "corpus.json")
    parser.add_argument("--frontend-lock", type=Path, default=HERE / "frontends.lock.json", help="immutable frontend inputs; use an archived lock to reproduce a previous matrix")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--oracle", choices=("live", "recorded", "skip"), default="live")
    parser.add_argument("--oracle-dir", type=Path)
    parser.add_argument("--xterm", default="xterm")
    parser.add_argument("--native", choices=("run", "skip", "recorded"), default="run")
    parser.add_argument("--native-dir", type=Path)
    parser.add_argument("--gate", choices=("full", "capture", "semantics"), default="full")
    parser.add_argument("--fragmentation", nargs="+", choices=("whole", "byte"), default=["whole", "byte"])
    parser.add_argument("--cargo", default="cargo")
    parser.add_argument("--rustc", default="rustc")
    parser.add_argument("--node", default="node")
    parser.add_argument("--allow-current-frontends", action="store_true")
    args = parser.parse_args()
    args.family, args.core, args.corpus = args.family.resolve(), args.core.resolve(), args.corpus.resolve()
    require(len(set(args.fragmentation)) == len(args.fragmentation), "duplicate fragmentation modes")
    return run(args)


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        raise SystemExit(str(error))
