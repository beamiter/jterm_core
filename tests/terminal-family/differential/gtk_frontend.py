#!/usr/bin/env python3
"""Run existing production GTK regressions, with fail-closed JSON evidence.

This wrapper deliberately does NOT implement cell-coordinate corpus replay.
It reuses the application's established native_selection.py / native.py paths:
real PTY, mapped GTK text, pointer/keyboard input and X11 clipboard. Passing
--corpus records every requested case as blocked, even if the existing native
regressions pass. Those runs are never presented as xterm398 comparisons.

Examples:
  python3 gtk_frontend.py --frontend anvil --binary /path/to/anvil \
      --output /tmp/anvil-native.json
  python3 gtk_frontend.py --frontend forge --binary /path/to/forge \
      --corpus cases.json --output /tmp/forge-native.json

Exit status: 0 = selected existing regressions passed, 1 = failed/error,
2 = blocked or requested corpus cases remain unexecuted.
"""

import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import time


ROOT = Path(__file__).resolve().parents[3]
FIXTURES = ROOT / "crates/jterm_gtk_view/tests"
CORPUS_BLOCKER = (
    "Exact cell-coordinate replay and selection mapping for the GTK frontend "
    "have not been implemented. Existing native regressions do not execute "
    "these corpus cases and do not compare them with xterm398."
)


def timestamp():
    return datetime.now(timezone.utc).isoformat()


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def source_identity():
    result = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=ROOT, text=True,
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=10,
    )
    return {
        "repository_commit": result.stdout.strip() if result.returncode == 0 else None,
        "fixtures": {
            name: {"path": str((FIXTURES / name).relative_to(ROOT)),
                   "sha256": sha256(FIXTURES / name)}
            for name in ("native_selection.py", "native.py", "native_jsh.py", "fullscreen_apps.py")
            if (FIXTURES / name).is_file()
        },
    }


def corpus_metadata(path):
    """Only inventory the corpus; do not imply that its operations were run."""
    raw = path.read_bytes()
    data = json.loads(raw)
    if not isinstance(data, dict) or not isinstance(data.get("cases"), list):
        raise ValueError("corpus must be an object containing a cases array")
    seen = set()
    rows = []
    for case in data["cases"]:
        if not isinstance(case, dict) or not isinstance(case.get("id"), str) or not case["id"]:
            raise ValueError("each corpus case needs a nonempty string id")
        if case["id"] in seen:
            raise ValueError("duplicate corpus case id: " + case["id"])
        seen.add(case["id"])
        rows.append({
            "id": case["id"], "categories": case.get("categories", []),
            "scope": "frontend-corpus-differential", "status": "blocked",
            "executed": False, "oracle_compared": False, "reason": CORPUS_BLOCKER,
        })
    return {"path": str(path), "sha256": hashlib.sha256(raw).hexdigest(),
            "replayed": False, "case_count": len(rows)}, rows


def preflight(binary, python, suite):
    blockers = []
    if not binary.is_file():
        blockers.append("frontend binary does not exist: " + str(binary))
    elif not os.access(binary, os.X_OK):
        blockers.append("frontend binary is not executable: " + str(binary))
    programs = ["dbus-run-session", "xvfb-run", "Xvfb", "xauth", "xdotool", "xclip"]
    if suite in ("ordinary", "all"):
        programs.append("import")  # ImageMagick: the existing TUI test observes pixels.
        if not (shutil.which("vim") or shutil.which("vim.tiny")):
            blockers.append("vim or vim.tiny is required by the existing TUI regression")
    for program in programs:
        if not shutil.which(program):
            blockers.append("required executable missing: " + program)
    if not python.is_file() or not os.access(python, os.X_OK):
        blockers.append("system Python is not executable: " + str(python))
    else:
        probe = subprocess.run(
            [str(python), "-c", "import ctypes, gi; "
             "ctypes.CDLL('libgtk-4.so.1'); ctypes.CDLL('libadwaita-1.so.0'); "
             "gi.require_version('Atspi','2.0'); from gi.repository import Atspi, Gio, GLib"],
            text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=15,
        )
        if probe.returncode:
            blockers.append("GTK4/libadwaita runtime or Python AT-SPI unavailable: "
                            + probe.stdout.strip()[-3000:])
    for name in ("native_selection.py", "native.py", "native_jsh.py", "fullscreen_apps.py"):
        if not (FIXTURES / name).is_file():
            blockers.append("upstream native fixture missing: " + name)
    return blockers


def run_fixture(identifier, arguments, markers, log_path, timeout, python):
    command = [
        "dbus-run-session", "--", "xvfb-run", "-a",
        "--server-args=-screen 0 1440x1100x24 -nolisten tcp",
        str(python), "-B", *map(str, arguments),
    ]
    environment = os.environ.copy()
    # These upstream fixtures use assertions. Never permit an optimized Python
    # invocation to turn a zero exit status into an empty acceptance claim.
    for key in ("PYTHONOPTIMIZE", "PYTHONPATH", "PYTHONSTARTUP"):
        environment.pop(key, None)
    environment["PYTHONNOUSERSITE"] = "1"
    began = time.monotonic()
    timed_out = False
    with log_path.open("wb") as log:
        process = subprocess.Popen(command, cwd=ROOT, env=environment,
                                   stdout=log, stderr=subprocess.STDOUT,
                                   start_new_session=True)
        try:
            returncode = process.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            timed_out = True
            os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            returncode = process.returncode
    content = log_path.read_text(errors="replace")
    missing = [marker for marker in markers if marker not in content]
    passed = not timed_out and returncode == 0 and not missing
    return {
        "id": identifier, "scope": "existing-native-regression",
        "status": "pass" if passed else "fail", "executed": True,
        "oracle_compared": False, "command": command, "exit_code": returncode,
        "timed_out": timed_out, "duration_seconds": round(time.monotonic() - began, 3),
        "log": str(log_path), "log_sha256": sha256(log_path),
        "required_success_markers": markers, "missing_success_markers": missing,
    }


def save_report(path, report):
    path.parent.mkdir(parents=True, exist_ok=True)
    report["finished_at"] = timestamp()
    temporary = path.with_name(path.name + ".tmp")
    temporary.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n")
    temporary.replace(path)
    print(json.dumps({"frontend": report["frontend"], "status": report["status"],
                      "scope": report["scope"], "output": str(path)}, ensure_ascii=False))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--frontend", required=True, choices=("anvil", "forge"))
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--corpus", type=Path,
                        help="inventory cases as blocked; this wrapper does not replay the corpus")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--suite", choices=("selection", "ordinary", "all"), default="all")
    parser.add_argument("--python", type=Path, default=Path("/usr/bin/python3"))
    parser.add_argument("--timeout", type=float, default=240,
                        help="timeout in seconds for each existing native fixture")
    args = parser.parse_args(argv)
    if args.timeout <= 0:
        parser.error("--timeout must be positive")
    output = args.output.resolve()
    binary = args.binary.resolve()
    report = {
        "schema_version": 1, "frontend": args.frontend,
        "scope": "existing-native-regression", "started_at": timestamp(),
        "status": "blocked", "oracle_compared": False, "corpus_replayed": False,
        "binary": {"path": str(binary), "sha256": None,
                   "build_provenance": "not attested by this wrapper"},
        "blockers": [], "regressions": [], "cases": [],
        "limitations": [
            "Passing these existing tests is not xterm398 corpus acceptance.",
            "Binary-to-repository/dependency provenance requires a separate build receipt.",
            "This wrapper only runs isolated X11 regressions; Wayland is not exercised.",
        ],
    }
    try:
        if args.corpus:
            report["corpus"], report["cases"] = corpus_metadata(args.corpus.resolve())
            report["blockers"].append(CORPUS_BLOCKER)
        report["fixture_source"] = source_identity()
        blockers = preflight(binary, args.python.resolve(), args.suite)
        report["blockers"].extend(blockers)
        if binary.is_file():
            report["binary"]["sha256"] = sha256(binary)
        if blockers:
            save_report(output, report)
            return 2
        logs = output.parent / (output.stem + "-logs")
        logs.mkdir(parents=True, exist_ok=True)
        app = args.frontend
        if args.suite in ("selection", "all"):
            report["regressions"].append(run_fixture(
                "existing-cross-card-selection", [FIXTURES / "native_selection.py", app, binary],
                [f"{app} block cross selection passed:", f"{app} chat cross selection passed:"],
                logs / "selection.log", args.timeout, args.python.resolve(),
            ))
        if args.suite in ("ordinary", "all"):
            report["regressions"].append(run_fixture(
                "existing-ordinary-tui-resize-reflow-search",
                [FIXTURES / "native.py", app, binary, "--ordinary-panes", "--tui",
                 "--resize-history", "--history-search"],
                [f"{app} X11 ordinary shared shell passed:", f"{app} X11 TUI passed:",
                 f"{app} X11 resize passed:", f"{app} X11 history reflow passed:",
                 f"{app} X11 history search passed:"],
                logs / "ordinary.log", args.timeout, args.python.resolve(),
            ))
        if any(row["status"] != "pass" for row in report["regressions"]):
            report["status"] = "fail"
            exit_code = 1
        elif report["blockers"]:
            report["status"] = "blocked"
            exit_code = 2
        else:
            report["status"] = "pass"
            exit_code = 0
        save_report(output, report)
        return exit_code
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        report["status"] = "error"
        report["error"] = str(error)
        save_report(output, report)
        return 1


if __name__ == "__main__":
    sys.exit(main())
