#!/usr/bin/env python3
"""Run the actual Ember/Frost host against the shared corpus in a private copy.

The default mode preserves the frontend's manifest and Cargo.lock and invokes
one exact cfg(test) probe with --locked. Dependency/build failures are blocked
results, never Hosted-engine substitutes. --candidate-core is an explicitly
different experiment routed through the existing family-cargo.py helper.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import tomllib

HERE = Path(__file__).resolve().parent
TEST_NAME = "differential_native_probe::record_corpus"


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def git(checkout: Path, *arguments: str) -> str:
    return subprocess.check_output(["git", "-C", str(checkout), *arguments], text=True).strip()


def validate_corpus(corpus: dict) -> list[str]:
    if corpus.get("schema_version") != 1 or not isinstance(corpus.get("cases"), list) or not corpus["cases"]:
        raise ValueError("expected nonempty schema_version=1 corpus")
    ids = []
    for case in corpus["cases"]:
        identity = case.get("id")
        if not isinstance(identity, str) or not identity or identity in ids:
            raise ValueError("case ids must be unique nonempty strings")
        ids.append(identity)
        rows, cols = case.get("rows"), case.get("cols")
        if type(rows) is not int or type(cols) is not int or not (1 <= rows <= 1024 and 1 <= cols <= 4096):
            raise ValueError(f"{identity}: invalid initial geometry")
        operations = case.get("operations")
        if not isinstance(operations, list):
            raise ValueError(f"{identity}: operations must be an array")
        for operation in operations:
            if not isinstance(operation, dict) or len(operation) != 1:
                raise ValueError(f"{identity}: operation must have exactly one action")
            if "write" in operation:
                if not isinstance(operation["write"], str):
                    raise ValueError(f"{identity}: write must be a string")
                operation["write"].encode("utf-8", errors="strict")
            elif "resize" in operation:
                size = operation["resize"]
                if not isinstance(size, list) or len(size) != 2:
                    raise ValueError(f"{identity}: resize must be [rows,cols]")
                rows, cols = size
                if type(rows) is not int or type(cols) is not int or not (1 <= rows <= 1024 and 1 <= cols <= 4096):
                    raise ValueError(f"{identity}: invalid resize geometry")
            else:
                raise ValueError(f"{identity}: unsupported operation")
        selection = case.get("selection", {})
        if selection.get("mode", "stream") not in {"normal", "stream"}:
            raise ValueError(f"{identity}: this runner accepts visible stream selection only")
        offsets = []
        for endpoint in ("start", "end"):
            point = selection.get(endpoint)
            if not isinstance(point, list) or len(point) != 2 or any(type(x) is not int for x in point):
                raise ValueError(f"{identity}: invalid selection {endpoint}")
            row, col = point
            if not (0 <= row <= rows and 0 <= col <= cols and (row != rows or col == 0)):
                raise ValueError(f"{identity}: selection outside final geometry")
            offsets.append(row * cols + col)
        if offsets[0] == offsets[1]:
            raise ValueError(f"{identity}: empty selection")
    return ids


def source_receipt(checkout: Path) -> dict:
    files = {name: digest((checkout / name).read_bytes()) for name in ("Cargo.toml", "Cargo.lock")}
    locked = tomllib.loads((checkout / "Cargo.lock").read_text())
    return {
        "commit": git(checkout, "rev-parse", "HEAD"),
        "dirty": bool(git(checkout, "status", "--porcelain", "--untracked-files=no")),
        "files_sha256": files,
        "locked_dependencies": [
            {key: package[key] for key in ("name", "version", "source") if key in package}
            for package in locked["package"] if package["name"].startswith("jterm_")
        ],
    }


def run_logged(command: list[str], cwd: Path, environment: dict, log_path: Path, timeout: float) -> tuple[int, bool]:
    with log_path.open("wb") as log:
        process = subprocess.Popen(command, cwd=cwd, env=environment, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        try:
            return process.wait(timeout=timeout), False
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            return process.returncode, True


def candidate_layout(root: Path, candidate: Path, frontend: str, overlay: Path) -> Path:
    """Give family-cargo its expected siblings without changing any real tree."""
    helper = candidate / "scripts/family-cargo.py"
    if not helper.is_file():
        raise ValueError("candidate core does not contain scripts/family-cargo.py")
    jagent = candidate.parent / "jagent"
    if not (jagent / "Cargo.toml").is_file():
        raise ValueError("candidate family route requires a sibling jagent checkout")
    family = root / "candidate-family"
    core = family / "jterm_core"
    core.mkdir(parents=True)
    for entry in candidate.iterdir():
        if entry.name in {".git", "target", "scripts"}:
            continue
        (core / entry.name).symlink_to(entry, target_is_directory=entry.is_dir())
    (core / "scripts").mkdir()
    shutil.copy2(helper, core / "scripts/family-cargo.py")
    (family / frontend).symlink_to(overlay, target_is_directory=True)
    (family / "jagent").symlink_to(jagent, target_is_directory=True)
    return core / "scripts/family-cargo.py"


def replay_build(args: argparse.Namespace) -> int:
    """Replay a previously executed exact test binary, retaining its build proof.

    Private path dependencies change identity when copied under a new temporary
    directory. Reusing a verified binary allows another fragmentation/corpus
    pass without claiming that another Cargo build happened.
    """
    output = args.output.resolve()
    previous_path = args.reuse_build.resolve()
    if output == previous_path:
        raise ValueError("replay output must not overwrite its build receipt")
    output.parent.mkdir(parents=True, exist_ok=True)
    log_path = output.with_suffix(".cargo.log")
    raw_path = output.with_suffix(".observations.jsonl")
    report = {
        "schema_version": 1, "frontend": args.frontend,
        "execution_kind": "reused_verified_test_binary",
        "fragmentation": args.fragmentation, "status": "blocked", "results": [],
        "cargo_log": str(log_path), "observations_file": str(raw_path),
    }
    started = time.monotonic()
    try:
        if args.candidate_core:
            raise ValueError("--reuse-build cannot select a new candidate core")
        previous_bytes = previous_path.read_bytes()
        previous = json.loads(previous_bytes)
        if previous.get("status") != "observed" or previous.get("frontend") != args.frontend:
            raise ValueError("reuse needs a complete observation receipt for the same frontend")
        if not previous.get("executed_exactly_one_test") or not previous.get("private_manifest_and_lock_unchanged"):
            raise ValueError("build receipt lacks exact-test and immutable-lock proof")
        checkout = args.checkout.resolve(strict=True)
        source = source_receipt(checkout)
        if source["dirty"] or source != previous.get("source"):
            raise ValueError("frontend source or lock identity changed since the build")
        probe_sha256 = digest((HERE / "native_probe.rs").read_bytes())
        if probe_sha256 != previous.get("probe_sha256"):
            raise ValueError("native probe changed since the build")
        previous_log_path = Path(previous["cargo_log"])
        previous_log = previous_log_path.read_bytes()
        if digest(previous_log) != previous.get("cargo_log_sha256"):
            raise ValueError("previous execution log digest differs from its receipt")
        if previous.get("test_binary"):
            binary = Path(previous["test_binary"])
        else:
            matches = re.findall(r"(?m)^\s*Running unittests .+ \(([^\n]+)\)\s*$", previous_log.decode(errors="replace"))
            if len(matches) != 1:
                raise ValueError("Cargo log must identify exactly one test executable")
            binary = Path(matches[0])
        binary_sha256 = digest(binary.read_bytes())
        if previous.get("test_binary_sha256", binary_sha256) != binary_sha256:
            raise ValueError("test executable changed since its recorded digest")
        corpus_bytes = args.corpus.read_bytes()
        expected_ids = validate_corpus(json.loads(corpus_bytes))
        report.update(
            source=source, probe_sha256=probe_sha256,
            corpus_sha256=digest(corpus_bytes), mode=previous["mode"],
            scope=previous["scope"], cargo_version=previous.get("cargo_version"),
            test_binary=str(binary), test_binary_sha256=binary_sha256,
            build_receipt={"path": str(previous_path), "sha256": digest(previous_bytes),
                           "execution_log_sha256": digest(previous_log),
                           "new_cargo_build": False},
            private_manifest_and_lock_unchanged=True,
        )
        environment = os.environ.copy()
        environment["JTERM_DIFFERENTIAL_OBSERVATIONS"] = str(raw_path)
        environment["JTERM_DIFFERENTIAL_FRAGMENTATION"] = args.fragmentation
        raw_path.unlink(missing_ok=True)
        with tempfile.TemporaryDirectory(prefix="jterm-native-replay-") as temporary:
            corpus_path = Path(temporary) / "corpus.json"
            corpus_path.write_bytes(corpus_bytes)
            environment["JTERM_DIFFERENTIAL_CORPUS"] = str(corpus_path)
            command = [str(binary), TEST_NAME, "--exact", "--nocapture", "--test-threads=1"]
            report["command"] = command
            code, timed_out = run_logged(command, checkout, environment, log_path, args.timeout)
        report.update(exit_code=code, timed_out=timed_out, cargo_log_sha256=digest(log_path.read_bytes()))
        log = log_path.read_text(errors="replace")
        exactly_one = len(re.findall(r"(?m)^running 1 test\s*$", log)) == 1 and not re.search(r"(?m)^running (?:0|[2-9]|[1-9][0-9]+) tests?\s*$", log)
        report["executed_exactly_one_test"] = exactly_one
        if raw_path.exists():
            report["observations_sha256"] = digest(raw_path.read_bytes())
            report["results"] = [json.loads(line) for line in raw_path.read_text().splitlines() if line.strip()]
        if digest(binary.read_bytes()) != binary_sha256:
            raise ValueError("test executable changed during replay")
        if timed_out or code != 0:
            report["reason"] = "verified binary replay failed or timed out; inspect raw log"
            report["status"] = "harness_error" if exactly_one else "blocked"
        elif not exactly_one or [r.get("id") for r in report["results"]] != expected_ids:
            report["reason"] = "replay did not execute the one exact test and complete ordered corpus"
            report["status"] = "harness_error"
        elif any(r.get("status") != "observed" for r in report["results"]):
            report["reason"] = "production host did not produce every requested selection"
            report["status"] = "runtime_error"
        else:
            report["status"] = "observed"
            report["reason"] = "fresh corpus replay through the recorded frontend test executable; no new Cargo build"
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        report["reason"] = str(error)
    report["elapsed_seconds"] = round(time.monotonic() - started, 3)
    output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n")
    print(json.dumps({"frontend": args.frontend, "status": report["status"], "reason": report.get("reason"), "output": str(output)}, ensure_ascii=False))
    return 0 if report["status"] == "observed" else 2


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--frontend", "--app", dest="frontend", choices=("ember", "frost"), required=True)
    parser.add_argument("--checkout", type=Path, required=True)
    parser.add_argument("--corpus", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--fragmentation", choices=("whole", "byte"), default="whole")
    parser.add_argument("--timeout", type=float, default=900)
    parser.add_argument("--cargo", default=os.environ.get("CARGO", "cargo"))
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--candidate-core", type=Path,
                        help="explicit local-candidate experiment via family-cargo; never the published baseline")
    parser.add_argument("--reuse-build", type=Path,
                        help="replay a prior successful exact-test binary after checking source, lock, probe and log identities")
    args = parser.parse_args()
    if args.reuse_build:
        return replay_build(args)
    args.output = args.output.resolve()
    args.output.parent.mkdir(parents=True, exist_ok=True)
    log_path = args.output.with_suffix(".cargo.log")
    raw_path = args.output.with_suffix(".observations.jsonl")
    report = {
        "schema_version": 1, "frontend": args.frontend,
        "fragmentation": args.fragmentation,
        "mode": "explicit-candidate-family" if args.candidate_core else "published-locked",
        "status": "blocked", "results": [],
        "scope": "real frontend TerminalState parser, resize and raw selection copy; no native GUI, projected view or system clipboard",
        "cargo_log": str(log_path), "observations_file": str(raw_path),
        "probe_sha256": digest((HERE / "native_probe.rs").read_bytes()),
    }
    started = time.monotonic()
    try:
        checkout = args.checkout.resolve(strict=True)
        corpus_bytes = args.corpus.read_bytes()
        corpus = json.loads(corpus_bytes)
        expected_ids = validate_corpus(corpus)
        report["corpus_sha256"] = digest(corpus_bytes)
        report["source"] = source_receipt(checkout)
        if report["source"]["dirty"]:
            raise ValueError("frontend tracked sources are dirty; use an isolated committed checkout")
        cargo = shutil.which(args.cargo)
        if not cargo:
            raise ValueError(f"Cargo executable unavailable: {args.cargo}")
        report["cargo_version"] = subprocess.check_output([cargo, "--version"], text=True).strip()
        with tempfile.TemporaryDirectory(prefix=f"jterm-{args.frontend}-differential-") as temporary:
            root = Path(temporary)
            overlay = root / args.frontend
            shutil.copytree(checkout, overlay, symlinks=True,
                            ignore=shutil.ignore_patterns(".git", "target", "node_modules", "__pycache__"))
            entry = overlay / "src" / ("lib.rs" if args.frontend == "ember" else "main.rs")
            if entry.is_symlink():
                raise ValueError("test entry must be an owned file in the private source copy")
            entry.write_text(entry.read_text() + '\n#[cfg(test)]\n#[path = "differential_native_probe.rs"]\nmod differential_native_probe;\n')
            shutil.copy2(HERE / "native_probe.rs", overlay / "src/differential_native_probe.rs")
            saved_corpus = root / "corpus.json"
            saved_corpus.write_bytes(corpus_bytes)
            environment = os.environ.copy()
            environment["JTERM_DIFFERENTIAL_CORPUS"] = str(saved_corpus)
            environment["JTERM_DIFFERENTIAL_OBSERVATIONS"] = str(raw_path)
            environment["JTERM_DIFFERENTIAL_FRAGMENTATION"] = args.fragmentation
            # A persistent target permits the byte-fragmented replay to reuse
            # the exact same frontend build. Cargo still verifies its inputs.
            environment.setdefault("CARGO_TARGET_DIR", str(args.output.parent / f"target-{args.frontend}"))
            environment["CARGO_TARGET_DIR"] = str(Path(environment["CARGO_TARGET_DIR"]).resolve())
            environment["CARGO_TERM_COLOR"] = "never"
            target_args = ["--lib"] if args.frontend == "ember" else ["--bin", "frost"]
            cargo_args = ["test", "--locked", *target_args, TEST_NAME, "--", "--exact", "--nocapture", "--test-threads=1"]
            if args.offline:
                cargo_args.insert(1, "--offline")
            if args.candidate_core:
                candidate = args.candidate_core.resolve(strict=True)
                report["candidate_core"] = source_receipt(candidate)
                helper = candidate_layout(root, candidate, args.frontend, overlay)
                # family-cargo owns all candidate patches and private lockfiles.
                # --locked stays explicit: if the candidate cannot resolve that
                # graph, record a blocked experiment rather than repinning it.
                environment["PATH"] = str(Path(cargo).parent) + os.pathsep + environment.get("PATH", "")
                command = [sys.executable, str(helper), args.frontend, *cargo_args]
            else:
                command = [cargo, *cargo_args]
            report["command"] = command
            raw_path.unlink(missing_ok=True)
            code, timed_out = run_logged(command, overlay, environment, log_path, args.timeout)
            report["exit_code"] = code
            report["timed_out"] = timed_out
            log = log_path.read_text(errors="replace")
            report["cargo_log_sha256"] = digest(log_path.read_bytes())
            exactly_one = len(re.findall(r"(?m)^running 1 test\s*$", log)) == 1 and not re.search(r"(?m)^running (?:0|[2-9]|[1-9][0-9]+) tests?\s*$", log)
            report["executed_exactly_one_test"] = exactly_one
            unchanged = all(digest((overlay / name).read_bytes()) == expected for name, expected in report["source"]["files_sha256"].items())
            report["private_manifest_and_lock_unchanged"] = unchanged
            if raw_path.exists():
                report["observations_sha256"] = digest(raw_path.read_bytes())
                report["results"] = [json.loads(line) for line in raw_path.read_text().splitlines() if line.strip()]
            if timed_out:
                report["reason"] = "frontend build or probe exceeded the bounded timeout"
            elif code != 0:
                report["reason"] = "frontend build/probe failed; inspect unmodified Cargo log"
                if exactly_one:
                    report["status"] = "harness_error"
            elif not exactly_one:
                report["status"] = "harness_error"
                report["reason"] = "Cargo did not execute exactly one test; zero matches are not acceptance"
            elif not unchanged:
                report["status"] = "harness_error"
                report["reason"] = "published manifest or lockfile changed in the private copy"
            elif [result.get("id") for result in report["results"]] != expected_ids:
                report["status"] = "harness_error"
                report["reason"] = "observations do not cover the exact ordered corpus"
            elif any(result.get("status") != "observed" for result in report["results"]):
                report["status"] = "runtime_error"
                report["reason"] = "production host did not produce a valid selection for every case"
            else:
                report["status"] = "observed"
                report["reason"] = "byte observations complete; compare them with independent xterm receipts"
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        report["reason"] = str(error)
    report["elapsed_seconds"] = round(time.monotonic() - started, 3)
    args.output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n")
    print(json.dumps({"frontend": args.frontend, "status": report["status"], "reason": report.get("reason"), "output": str(args.output)}, ensure_ascii=False))
    return 0 if report["status"] == "observed" else 2


if __name__ == "__main__":
    raise SystemExit(main())
