#!/usr/bin/env python3
"""Check retained two-device fake-Codex/X11 approval evidence without live access."""
import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import sys


class Invalid(ValueError):
    pass


def require(value, message):
    if not value:
        raise Invalid(message)


def pairs(items):
    result = {}
    for key, value in items:
        require(key not in result, f"duplicate JSON key: {key}")
        result[key] = value
    return result


def decode(text):
    return json.loads(text, object_pairs_hook=pairs)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def sha(value):
    return isinstance(value, str) and re.fullmatch(r"[0-9a-f]{64}", value)


def verify(archive, expected_manifest=None):
    root = archive.resolve(strict=True)
    require(root.is_dir(), "archive must be a directory")

    def path(name):
        require(isinstance(name, str) and name, "empty/non-string artifact reference")
        relative = PurePosixPath(name)
        require(not relative.is_absolute() and relative.as_posix() == name
                and not any(part in (".", "..") for part in relative.parts)
                and "\\" not in name, f"unsafe artifact reference: {name}")
        result = root
        for part in relative.parts:
            result /= part
            require(not result.is_symlink(), f"symlink artifact reference: {name}")
        require(result.is_file(), f"missing artifact: {name}")
        return result

    manifest_path = path("artifact-sha256.json")
    manifest_digest = digest(manifest_path)
    if expected_manifest is not None:
        require(sha(expected_manifest), "expected manifest digest must be lowercase SHA-256")
        require(manifest_digest == expected_manifest, "manifest digest differs from trusted reference")
    manifest = decode(manifest_path.read_text())
    require(isinstance(manifest, dict) and manifest, "empty/non-object artifact manifest")
    for name, expected in manifest.items():
        require(name != "artifact-sha256.json" and sha(expected), f"invalid manifest entry: {name}")
        require(digest(path(name)) == expected, f"artifact SHA-256 mismatch: {name}")
    require(not any(p.is_symlink() for p in root.rglob("*")), "symlink in archive")
    actual = {p.relative_to(root).as_posix() for p in root.rglob("*") if p.is_file()}
    require(actual == set(manifest) | {"artifact-sha256.json"}, "manifest coverage differs from archive files")

    def artifact(name):
        require(name in manifest, f"unmanifested artifact reference: {name}")
        return path(name)

    def load(name):
        return decode(artifact(name).read_text())

    receiver = load("receiver/report.json")
    official = load("official-result.json")
    final = load("final-receipt.json")
    cleanup = load("cleanup-verification.json")
    machine = load("second-device-readonly-20261204.json")
    require(machine["exit_code"] == 0 and sha(machine["known_hosts_sha256"]), "SSH identity receipt failed")
    remote_probe = decode(machine["stdout"])
    local, remote = receiver["local_identity"], receiver["remote_identity"]
    for field in ("boot_sha256", "machine_sha256"):
        require(sha(local[field]) and sha(remote[field]) and local[field] != remote[field],
                f"devices not independently identified: {field}")
        require(remote[field] == remote_probe[field], f"remote identity differs from SSH probe: {field}")
    require(remote["ready"] is True and type(remote["pid"]) is int and remote["pid"] > 0,
            "invalid remote process identity")
    require(sha(receiver["forge_sha256"]) and remote["sha256"] == remote["live_exe_sha256"]
            == receiver["forge_sha256"] == final["forge_binary"]["sha256"], "receiver executable identity differs")
    require(sha(receiver["aether_sha256"]) and receiver["aether_sha256"]
            == final["aether_binary"]["sha256"], "Aether executable identity differs")
    require(final["local_identity"] == local and final["remote_identity"] == remote,
            "summary machine identity differs from raw receiver")

    before = receiver["before"]
    task_id = before["id"]
    require(task_id.startswith("jterm:task:v1:"), "unexpected canonical task identity")
    canonical = decode(task_id.removeprefix("jterm:task:v1:"))
    require(len(canonical) == 3 and canonical[1] == before["namespace"]
            and canonical[2] == before["task"]["id"], "canonical task binding differs")
    pending = before["view"]["pending_approvals"]
    require(len(pending) == 1 and pending[0]["kind"] == "Command"
            and pending[0]["command"] == "printf fixture-only" and pending[0]["id"],
            "expected one unchanged harmless fixture approval")
    snapshots = [before, receiver["active"], receiver["released"]["snapshot"], receiver["after"]]
    for snapshot in snapshots:
        for field in ("id", "incarnation", "runtime_epoch"):
            require(snapshot[field] == before[field] and before[field], f"changed native {field}")
        require(snapshot["task"]["id"] == canonical[2] and snapshot["task"]["provider"] == "codex"
                and snapshot["task"]["runtime_kind"] == "native" and snapshot["live"] is True,
                "task/provider no longer live and native")
        require(snapshot["view"]["pending_approvals"] == pending, "pending request changed during remote visit")
        require(snapshot["view"]["provider_thread_id"] == before["view"]["provider_thread_id"],
                "provider thread changed during remote visit")
    require([s["sequence"] for s in snapshots] == sorted(s["sequence"] for s in snapshots),
            "host snapshot sequences regressed")
    conflict = receiver["competing_attach"]
    require(set(conflict) == {"Err"} and "another live view" in conflict["Err"].lower(),
            "competing controller was not refused")
    control = receiver["released"]["control"]
    require(control["id"] == task_id and control["incarnation"] == before["incarnation"]
            and control["generation"], "no task-bound released lease witness")
    require(receiver["receiver_exit_code"] == final["receiver_exit_code"] == 0
            and receiver["remote_runtime_removed"] is True, "receiver did not exit/clean up")
    require(cleanup == final["cleanup"] and cleanup["remote_gui_pid_gone"] is True
            and cleanup["private_runtime_removed"] is True, "independent cleanup receipt failed")

    continuation = official["native_task_external_device_handoff"]
    launch = receiver["provider_launch"]
    require(continuation["task_id"] == task_id
            and continuation["incarnation"] == before["incarnation"]
            and continuation["runtime_epoch"] == before["runtime_epoch"], "official continuation identity changed")
    require(type(launch["pid"]) is int and launch["pid"] > 0
            and launch["pid"] == continuation["provider_pid"]
            and launch["thread"] == continuation["provider_thread"] == before["view"]["provider_thread_id"]
            and launch["cwd"] == before["task"]["worktree_path"], "provider launch/thread/worktree changed")
    require(type(continuation["provider_launches"]) is int and type(continuation["followup_count"]) is int
            and continuation["provider_launches"] == 1 and continuation["followup_count"] == 1
            and continuation["approval_decision"] == "decline", "duplicate launch/decision/follow-up")
    for field in ("native_task_codex_systemd_scope", "native_task_conflicting_view_refused",
                  "native_task_reopens_exact_pending_approval", "native_task_decline_receipt_once",
                  "native_task_followup_uses_same_process_and_thread_once",
                  "native_task_external_device_handoff_checked"):
        require(official[field] is True, f"official acceptance failed: {field}")
    require(final["same_provider"] == continuation and final["official_exit_code"] == 0,
            "summary differs from official continuation")
    results = [decode(line) for line in artifact("official-attempt4.log").read_text().splitlines()
               if line.startswith('{"native_task_shared_host_isolated_worktree"')]
    require(results == [official], "official raw log/result missing, duplicated or inconsistent")

    approval = load("receiver/remote-approval.json")
    for name in ("Approve", "Deny"):
        require(any(n["name"] == name and n["role"] == "push button" and n["sensitive"] is True
                    for n in approval), f"real receiver approval control absent: {name}")
    require(any("printf fixture-only" in n["name"] + n["text"] for n in approval), "command absent from GUI evidence")
    close_review = load("receiver/remote-close-review.json")
    require(any(n["name"] == "Close Window" and n["role"] == "push button" for n in close_review)
            and any("unverified shell activity" in n["name"] for n in close_review),
            "ordinary receiver shell close review missing")
    terminal = load("receiver/remote-terminal-after-release.json")
    require(any(n["name"] == "Agent Tasks" and n["role"] == "push button" for n in terminal)
            and not any(n["name"] == "Close Tasks panel" and n["role"] == "push button" for n in terminal),
            "native task panel remained open after release")
    require(not any(n["name"] == "Approve" and n["role"] == "push button" for n in terminal),
            "approval control remained after native view release")
    for name in ("remote-terminal.png", "remote-approval.png", "remote-terminal-after-release.png"):
        require(artifact("receiver/" + name).read_bytes().startswith(b"\x89PNG\r\n\x1a\n"), "invalid remote screenshot")
    windows = load("local-window-evidence.json")
    require(len(windows) >= 2 and len({w["pid"] for w in windows}) == len(windows), "missing distinct local reopen evidence")
    for window in windows:
        require(window["owned_ancestor"] is True and window["window"], "unowned local window reference")
        require(artifact(window["image"]).read_bytes().startswith(b"\x89PNG\r\n\x1a\n"), "invalid local screenshot")
    return dict(verified=True, manifest_sha256=manifest_digest, task_id=task_id,
                provider_pid=launch["pid"], scope="Recorded two-device private-X11 fake-Codex evidence consistency",
                authenticity="Externally anchored manifest" if expected_manifest else "Manifest integrity only; no external authenticity anchor")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--manifest-sha256", help="trusted manifest SHA-256 obtained separately")
    args = parser.parse_args()
    try:
        result = verify(args.archive, args.manifest_sha256)
    except (Invalid, OSError, ValueError, KeyError, TypeError, IndexError, AttributeError) as error:
        print(f"Two-device approval evidence invalid: {error}", file=sys.stderr)
        return 1
    print(json.dumps(result, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
