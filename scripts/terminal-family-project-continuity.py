#!/usr/bin/env python3
"""Verify the retained native evidence for one project continued across five clients."""
import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import sys
import uuid

CLIENTS = ("anvil", "forge", "ember", "frost", "aether")
IDENTITY = ("id", "pid", "process_start", "epoch", "provider_pty")
MARKER = re.compile(r"[A-Za-z0-9._-]{1,48}")


def require(value, message):
    if not value:
        raise ValueError(message)


def sha(value, length=64):
    return isinstance(value, str) and re.fullmatch(f"[0-9a-f]{{{length}}}", value)


def digest(path):
    hash_state = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            hash_state.update(chunk)
    return hash_state.hexdigest()


def unique_pairs(items):
    result = {}
    for key, value in items:
        require(key not in result, f"duplicate JSON key {key}")
        result[key] = value
    return result


def decode(path):
    return json.loads(path.read_text(), object_pairs_hook=unique_pairs)


def artifact_reader(root, expected_manifest):
    root = root.resolve(strict=True)
    require(root.is_dir(), "evidence must be a directory")

    def member(name):
        require(isinstance(name, str) and name and "\\" not in name, "invalid artifact reference")
        relative = PurePosixPath(name)
        require(not relative.is_absolute() and relative.as_posix() == name
                and ".." not in relative.parts, f"unsafe artifact reference {name}")
        path = root
        for part in relative.parts:
            path /= part
            require(not path.is_symlink(), f"symlink artifact {name}")
        require(path.is_file(), f"missing artifact {name}")
        return path

    manifest_path = member("artifact-sha256.json")
    manifest_sha = digest(manifest_path)
    if expected_manifest is not None:
        require(sha(expected_manifest) and expected_manifest == manifest_sha,
                "trusted artifact manifest digest differs")
    manifest = decode(manifest_path)
    require(isinstance(manifest, dict) and manifest, "invalid artifact manifest")
    require("artifact-sha256.json" not in manifest, "manifest cannot reference itself")
    for name, expected in manifest.items():
        require(sha(expected) and expected == digest(member(name)), f"artifact digest differs for {name}")
    require(not any(path.is_symlink() for path in root.rglob("*")), "symlink in the evidence bundle")
    actual = {path.relative_to(root).as_posix() for path in root.rglob("*") if path.is_file()}
    require(actual == set(manifest) | {"artifact-sha256.json"}, "artifact manifest does not cover the full bundle")

    def load(name):
        require(name in manifest, f"unmanifested artifact {name}")
        return decode(member(name))

    return load, manifest, manifest_sha


def indexed(items, field, expected, subject):
    values = {item[field]: item for item in items}
    require(len(values) == len(items) and set(values) == expected, f"{subject} identities differ")
    return values


def replies(lines):
    return [line.removeprefix("REPLY:") for line in lines if line.startswith("REPLY:")]


def screen_lines(text):
    return [line.rstrip() for line in text.splitlines()]


def frame_lines(frame):
    return ["".join(cell["text"] for cell in row if cell["width"]).rstrip() for row in frame["rows"]]


def check_checkpoint(checkpoint, fixture, runtimes, expected, state):
    require(checkpoint["working_set"] == fixture["snapshot"], "project working set changed during handoff")
    require(checkpoint["provider_trace"] == fixture["trace_before"], "provider launch trace changed")
    rows = indexed(checkpoint["terminals"], "id", set(runtimes), "host terminal")
    for identifier, terminal in rows.items():
        original = runtimes[identifier]
        require(all(terminal[field] == original[field] for field in IDENTITY),
                f"original terminal process or PTY changed for {identifier}")
        require(terminal["state"] == state, f"unexpected writer state for {identifier}")
        require(terminal["frame_epoch"] == 1 and terminal["frame_session"] == original["epoch"].replace("-", ""),
                f"observed frame belongs to a different terminal for {identifier}")
        require(replies(terminal["lines"]) == expected[identifier],
                f"provider replies are missing, repeated, reordered or attached to the wrong terminal for {identifier}")


def check_native_report(app, report, leg, stage, fixture, runtimes, manifest):
    require(report["passed"] is True, f"{app} native run did not pass")
    require(all(report[field] == stage[field] for field in ("local_identity", "remote_identity")),
            f"{app} ran against different devices")
    require(report["core_source"] == stage["source"], f"{app} used a different owner source")
    if app == "aether":
        require(report["aether_source"] == leg["source"] and sha(report["aether_tree"], 40)
                and report["fixture_snapshot"] == fixture["snapshot"]
                and report["core_sha256"] == stage["binary_sha256"], "browser source or fixture mismatch")
        require(report["gateway_bundle_sha256"] == manifest.get("aether/gateway-source.tar.gz") == leg["artifact_sha256"],
                "browser gateway archive differs")
        require(report["driver_sha256"] == manifest.get("aether/executed-browser.py")
                and report["worker_sha256"] == manifest.get("aether/executed-browser-worker.mjs"),
                "browser driver archive differs")
        require(report["transport"]["ssh_host_key_pinned"] is True
                and report["own_remote_gateway_removed"] is True
                and report["private_browser_profile_removed"] is True
                and report["browser"]["physical_second_device"] is True, "browser transport or cleanup proof failed")
        records = report["browser"]["terminals"]
    else:
        require(report["app"] == app and report["source"] == leg["source"]
                and report["snapshot"] == fixture["snapshot"]
                and report["daemon_sha256"] == stage["binary_sha256"], f"{app} source or fixture mismatch")
        live = report["live_executable"]
        live_sha = live.get("live_exe_sha256", live.get("exe_sha256"))
        require(live_sha == report["binary_sha256"] == leg["artifact_sha256"],
                f"{app} live executable differs from the tested build")
        script = "executed-driver.py" if app in ("anvil", "forge") else "executed-run.py"
        require(report["driver_sha256"] == manifest.get(f"{app}/{script}"),
                f"{app} driver archive differs")
        if app in ("anvil", "forge"):
            require(report["stage_sha256"] == manifest.get("stage.json")
                    and report["manifest_sha256"] == manifest.get("ready.json")
                    and report["prior_sha256"] == manifest.get(f"{app}-prior.json"),
                    f"{app} fixture or incoming witness archive differs")
        records = report["terminals"]
    rows = indexed(records, "conversation", set(runtimes), f"{app} native terminal")
    for identifier, terminal in rows.items():
        prior = leg["previous_markers"][identifier]
        current = leg["new_markers"][identifier]
        require(terminal["epoch"] == runtimes[identifier]["epoch"]
                and terminal["marker"] == current and terminal["exact_reply_line"] == f"REPLY:{current}",
                f"{app} input was not observed on the selected original terminal")
        if app in ("anvil", "forge"):
            require(terminal["previous_marker"] == prior
                    and terminal["inherited_output_seen"] is True, f"{app} did not observe the preceding client")
            before, after = screen_lines(terminal["inherited_visible_text"]), screen_lines(terminal["visible_text"])
        elif app in ("ember", "frost"):
            require(terminal["prior_marker"] == prior and terminal["reply_seen"] is True,
                    f"{app} did not observe the preceding client in its native viewport")
            before, after = frame_lines(terminal["prior_frame"]), frame_lines(terminal["frame"])
            require(f"REPLY:{prior}" in screen_lines(terminal["prior_native_text"]),
                    f"{app} native text snapshot lacks the preceding client")
        else:
            require(terminal["previous_marker"] == prior and terminal["previous_witness_seen"] is True
                    and terminal["reply_seen"] is True and terminal["canvas"]["hidden"] is False,
                    "browser did not observe the preceding client in its viewport")
            before, after = screen_lines(terminal["initial_text"]), screen_lines(terminal["final_text"])
        require(f"REPLY:{prior}" in before and f"REPLY:{current}" in after,
                f"{app} retained screen evidence lacks the prior or current reply")


def verify(root, expected_manifest=None):
    load, manifest, manifest_sha = artifact_reader(root, expected_manifest)
    ledger = load("chain.json")
    tested_heads = load("tested-master-refs.json")
    require(ledger["schema"] == 1, "unexpected continuity evidence schema")
    require(tuple(leg["app"] for leg in ledger["legs"]) == CLIENTS, "expected the full ordered five-client chain")
    stage = load(ledger["stage"])
    fixture = load(ledger["fixture"])
    require(sha(ledger["core"], 40)
            and ledger["core"] == stage["source"] == fixture["source"] == tested_heads["jterm_core"]
            and sha(ledger["daemon_sha256"])
            and ledger["daemon_sha256"] == stage["binary_sha256"] == fixture["host_sha256"]
            and sha(stage["known_hosts_sha256"]), "fixture owner source or SSH pin receipt differs")
    for field in ("boot_sha256", "machine_sha256"):
        local, remote = stage["local_identity"][field], stage["remote_identity"][field]
        require(sha(local) and sha(remote) and local != remote, f"devices not independently identified for {field}")

    work = fixture["snapshot"]
    require(work["host_id"] == stage["remote_host_identity"] and work["root"] == fixture["project_root"]
            and sha(work["revision"]) and work["truncated"] is False and len(work["entries"]) == 2,
            "expected one complete two-terminal project working set")
    entries = {entry["conversation"]: entry for entry in work["entries"]}
    require(len(entries) == 2, "duplicate terminal in the reviewed project")
    runtimes = indexed(fixture["original_identities"], "id", set(entries), "fixture terminal")
    history = {}
    for identifier, entry in entries.items():
        runtime = runtimes[identifier]
        epoch = runtime["epoch"]
        require(entry["kind"] == "Cli" and entry["state"] == "running"
                and identifier.startswith("jterm:cli:v1:") and str(uuid.UUID(epoch)) == entry["epoch"] == epoch
                and type(runtime["pid"]) is int and runtime["pid"] > 0
                and re.fullmatch(r"[1-9][0-9]*", runtime["process_start"])
                and re.fullmatch(r"/dev/pts/[0-9]+",runtime["provider_pty"]["path"]),
                "invalid exact original runtime")
        require(entry["title"] in ("Project terminal 1", "Project terminal 2"), "unexpected fixture terminal title")
        history[identifier] = [f"original-writer-{entry['title'][-1]}"]
    seen = {values[0] for values in history.values()}
    require(seen == {"original-writer-1", "original-writer-2"}
            and len(fixture["trace_before"].splitlines()) == 2, "expected two distinct original providers")
    check_checkpoint(load(ledger["initial_attached"]), fixture, runtimes, history, "Attached")
    check_checkpoint(load(ledger["initial_detached"]), fixture, runtimes, history, "Running")

    for leg in ledger["legs"]:
        app = leg["app"]
        require(sha(leg["source"], 40) and leg["source"] == tested_heads.get(app)
                and sha(leg["artifact_sha256"]), f"invalid {app} source or artifact digest")
        targets = leg["new_markers"]
        require(set(targets) == set(runtimes) and len(set(targets.values())) == 2
                and all(isinstance(marker,str) and MARKER.fullmatch(marker) and marker not in seen
                        for marker in targets.values()), f"{app} terminal markers were reused or incomplete")
        require(leg["previous_markers"] == {key: value[-1] for key, value in history.items()},
                f"{app} did not receive the preceding client's handoff")
        check_checkpoint(load(leg["before"]), fixture, runtimes, history, "Running")
        check_native_report(app, load(leg["native_report"]), leg, stage, fixture, runtimes, manifest)
        for identifier, marker in targets.items():
            history[identifier].append(marker)
            seen.add(marker)
        check_checkpoint(load(leg["after"]), fixture, runtimes, history, "Running")

    final = load(ledger["final_fixture"])
    require(final["passed"] is True and final["same_pid_epoch_pty"] is True
            and final["provider_starts"] == 2 and final["source"] == stage["source"]
            and final["host_sha256"] == stage["binary_sha256"]
            and final["project_snapshot"] == work
            and final["original_identities"] == fixture["original_identities"]
            and final["trace"] == fixture["trace_before"], "final fixture identity receipt differs")
    final_rows = indexed(final["final_runtimes"], "id", set(runtimes), "final fixture")
    require(all(row["state"] == "Running" and all(row[field] == runtimes[key][field]
                for field in ("pid", "process_start", "epoch")) for key, row in final_rows.items()),
            "final owning host did not retain both original terminals detached")
    cleanup = load(ledger["cleanup"])
    require(cleanup["remote_fixture_directory_removed"] is True
            and cleanup["remote_stage_directory_removed"] is True, "remote test fixture was not cleaned up")
    return {"passed": True, "clients": list(CLIENTS), "terminals": len(runtimes),
            "provider_starts": 2, "artifact_manifest_sha256": manifest_sha}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--manifest-sha256", help="trusted SHA-256 of artifact-sha256.json")
    args = parser.parse_args()
    try:
        print(json.dumps(verify(args.archive,args.manifest_sha256),indent=2))
        return 0
    except (ValueError, OSError, KeyError, TypeError, AttributeError) as error:
        print(f"Project continuity evidence failed: {error}",file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
