#!/usr/bin/env python3
"""Recompute native desktop resource receipts from a completed recording."""

import argparse
from hashlib import sha256
from io import BytesIO
import json
import os
from pathlib import Path
import re
import statistics


PHASES = (("idle", "idle"), ("output", "flood"),
          ("hidden_output", "flood"), ("restored_idle", "idle"))
COLORS = ((17, 223, 87), (229, 39, 137), (47, 119, 233), (231, 177, 23), (151, 67, 219))
RESOURCES = ("owned_scope_rss_bytes", "owned_scope_pss_bytes", "host_threads", "host_fds")
ROLLUP_BREAKDOWN = ("private_clean", "private_dirty", "pss_anon", "pss_file", "pss_shmem")
ACTIVITY = ("xdamage_notifications", "xdamage_private_root_notifications")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def natural(value):
    return type(value) is int and value >= 0


def identity(row):
    pid, parent, start = (row[key] for key in ("pid", "parent_pid", "start_ticks"))
    require(natural(pid) and pid > 0 and natural(parent)
            and isinstance(start, str) and start.isdecimal() and int(start) > 0,
            "invalid process identity")
    return pid, parent, start


def process_tree(tree):
    host = tree["host"]
    root = identity(host)[0]
    records = {}
    for row in tree["descendants_including_host"]:
        pid, _, _ = identity(row)
        rss, pss = row["rss_bytes"], row["pss_bytes"]
        require(pid not in records and natural(rss) and natural(pss) and pss <= rss,
                "duplicate process or invalid raw RSS/PSS")
        for component in ROLLUP_BREAKDOWN:
            field = f"{component}_bytes"
            require(field not in row or natural(row[field]), "invalid raw process memory breakdown")
        name = row.get("executable_basename")
        require(name is None or (isinstance(name, str) and name not in {"", ".", ".."}
                                 and "/" not in name and "\0" not in name),
                "invalid process executable basename")
        records[pid] = row
    require(records.get(root) == host, "process-tree host missing from its raw census")
    for pid in records:
        active = set()
        while pid != root:
            require(pid in records and pid not in active, "invalid process-tree ancestry")
            active.add(pid)
            pid = records[pid]["parent_pid"]
    totals = {f"summed_{kind}_bytes": sum(row[f"{kind}_bytes"] for row in records.values())
              for kind in ("rss", "pss")}
    require(all(tree[field] == value for field, value in totals.items()),
            "reported descendant RSS/PSS differs from the raw census")
    require(natural(tree["host_threads"]) and tree["host_threads"] > 0
            and natural(tree["host_fds"]), "invalid resource counters on an owned process")
    return records, totals


def sample_scope(sample, host, witness):
    records, totals = process_tree(sample)
    pid, parent, start = identity(sample["host"])
    require((pid, start) == host, "desktop PID or birth changed during measurement")
    for adopted in sample["adopted_process_trees"]:
        adopted_records, adopted_totals = process_tree(adopted)
        require(identity(adopted["host"])[1] == parent
                and records.keys().isdisjoint(adopted_records), "overlapping or foreign adopted process tree")
        records.update(adopted_records)
        for field, value in adopted_totals.items():
            totals[field] += value
    require(witness[0] in records and identity(records[witness[0]])[2] == witness[1],
            "native PTY witness missing from sampled ownership")
    require(all(sample[f"owned_scope_{kind}_bytes"] == totals[f"summed_{kind}_bytes"]
                for kind in ("rss", "pss")), "reported owned-scope RSS/PSS differs from raw trees")
    return records


def checkpoint(row, generation, mode, previous=None):
    fields = ("requested_ns", "observed_ns", "accepted_output_bytes", "accepted_payload_bytes")
    require(all(natural(row[key]) for key in fields) and row["generation"] == generation
            and row["mode"] == mode, "invalid checkpoint generation, mode or counters")
    require(row["requested_ns"] <= row["observed_ns"]
            and row["accepted_payload_bytes"] <= row["accepted_output_bytes"],
            "invalid checkpoint timestamp or payload extent")
    if previous:
        require(row["requested_ns"] >= previous["observed_ns"]
                and row["accepted_output_bytes"] >= previous["accepted_output_bytes"]
                and row["accepted_payload_bytes"] >= previous["accepted_payload_bytes"],
                "checkpoint time or byte counters moved backwards")


def statistics_for(values):
    return dict(first=values[0], last=values[-1], peak=max(values), median=statistics.median(values))


def verify_phase(phase, generation, mode, rows, host, witness, seconds, previous, damage_available):
    start, end = phase["witness_start"], phase["witness_end"]
    checkpoint(start, generation, mode, previous)
    require(natural(phase["samples"]) and phase["samples"] > 0, "a measured phase needs samples")
    values = {field: [] for field in RESOURCES}
    damage = dict.fromkeys(ACTIVITY, 0 if damage_available else None)
    latest = start
    last_observer_time = start["observed_ns"]
    processes = {}
    for index in range(phase["samples"]):
        row = next(rows, None)
        require(row is not None and natural(row["cycle"]) and natural(row["sample"])
                and (row["cycle"], row["phase"], row["sample"])
                == (phase["cycle"], phase["phase"], index), "raw sample sequence is incomplete or out of order")
        progress = row["witness_progress"]
        checkpoint(progress, generation, mode, latest)
        require(natural(row["observer_ns"]) and natural(row["observer_sampling_ns"])
                and last_observer_time <= row["observer_ns"] <= end["requested_ns"]
                and progress["observed_ns"] <= row["observer_ns"], "sample lies outside its observed phase")
        records = sample_scope(row, host, witness)
        if phase["phase"] == "restored_idle":
            for pid, process in records.items():
                key = (pid, process["start_ticks"])
                processes.setdefault(key, []).append(process)
        for field in RESOURCES:
            values[field].append(row[field])
        for field in ACTIVITY:
            if damage_available:
                require(natural(row[field]), "invalid raw damage notification count")
                damage[field] += row[field]
            else:
                require(row[field] is None, "damage notifications reported without XDamage")
        latest = progress
        last_observer_time = row["observer_ns"]
    checkpoint(end, generation, mode, latest)
    elapsed = end["observed_ns"] - start["observed_ns"]
    output = end["accepted_output_bytes"] - start["accepted_output_bytes"]
    payload = end["accepted_payload_bytes"] - start["accepted_payload_bytes"]
    require(elapsed > 0 and elapsed == phase["elapsed_ns"] and elapsed >= int(seconds * 1e9),
            "measured phase duration differs or is too short")
    require(0 <= payload <= output and (mode == "flood") == (payload > 0)
            and output == phase["accepted_pty_bytes"] and payload == phase["accepted_payload_bytes"]
            and payload * 1e9 / elapsed == phase["accepted_payload_bytes_per_second"],
            "reported phase byte progress differs from native checkpoints")
    require(all(phase[field] == value for field, value in damage.items()), "damage totals differ from raw samples")
    require(phase["resources"] == {field: statistics_for(samples) for field, samples in values.items()},
            "phase resource summaries differ from raw samples")
    return end, processes


def restored_process_summary(processes, host_pid, witness_pid):
    summary = []
    for (pid, start_ticks), rows in sorted(processes.items()):
        role = "desktop" if pid == host_pid else "pty_witness" if pid == witness_pid else "helper"
        names = {row["executable_basename"] for row in rows if row.get("executable_basename") is not None}
        process = dict(
            pid=pid, start_ticks=start_ticks, role=role, sampled_rows=len(rows),
            executable_basenames=sorted(names),
            rss_median_bytes=statistics.median(row["rss_bytes"] for row in rows),
            pss_median_bytes=statistics.median(row["pss_bytes"] for row in rows),
        )
        for component in ROLLUP_BREAKDOWN:
            field = f"{component}_bytes"
            if all(field in row for row in rows):
                process[f"{component}_median_bytes"] = statistics.median(row[field] for row in rows)
        summary.append(process)
    return summary


def verify_cleanup(report, witness_done, ack):
    require(report["graceful_close_exit_code"] == 0 and not report.get("forced_cleanup")
            and not report.get("forced_fixture_cleanup") and report["owned_child_subreaper"] is True,
            "missing clean desktop exit or owned fixture scope")
    teardown = report["fixture_helper_teardown"]
    surviving = {identity(row) for row in report["owned_helpers_after_gui_exit"]}
    reaped = set()
    for row in teardown["helpers"]:
        process = identity(row)
        require(process not in reaped and row["reaped"] is True and type(row["kill_sent"]) is bool
                and natural(row["wait_status"])
                and os.waitstatus_to_exitcode(row["wait_status"]) == row["exit_code"],
                "missing or inconsistent helper reap receipt")
        reaped.add(process)
    require(surviving <= reaped and teardown["remaining"] == []
            and teardown["forced"] == any(row["kill_sent"] for row in teardown["helpers"]),
            "owned helper cleanup evidence is incomplete")
    require(witness_done["status"] == "passed" and ack["mode"] == "quit"
            and ack["generation"] == witness_done["generation"] == report["cycles"] * len(PHASES) + 1
            and ack["accepted_output_bytes"] == witness_done["accepted_output_bytes"]
            and ack["accepted_output_bytes"] >= report["phases"][-1]["witness_end"]["accepted_output_bytes"],
            "missing final PTY witness receipt")


def verify_recovery(report):
    recovery = []
    for offset in range(0, len(report["phases"]), len(PHASES)):
        idle, _, _, restored = report["phases"][offset:offset + len(PHASES)]
        baseline = idle["resources"]["owned_scope_pss_bytes"]["median"]
        returned = restored["resources"]["owned_scope_pss_bytes"]["median"]
        recovery.append(dict(
            cycle=idle["cycle"], initial_median_pss_bytes=baseline, restored_median_pss_bytes=returned,
            delta_pss_bytes=returned - baseline, restored_observed_ns=restored["witness_end"]["observed_ns"],
        ))
    require(recovery == report["idle_recovery"], "recorded recovery summaries differ from observed phases")
    if len(recovery) > 1:
        first, last = recovery[0], recovery[-1]
        elapsed = last["restored_observed_ns"] - first["restored_observed_ns"]
        delta = last["restored_median_pss_bytes"] - first["restored_median_pss_bytes"]
        require(elapsed > 0 and report["restored_idle_trend"] == dict(
            elapsed_ns=elapsed, delta_pss_bytes=delta, pss_bytes_per_minute=delta * 60e9 / elapsed,
        ), "recorded restored-idle PSS trend differs from observed phases")


def verify_color(data, generation):
    from PIL import Image
    with Image.open(BytesIO(data)) as image:
        pixels = image.convert("RGB")
        require(sum(value == COLORS[generation % len(COLORS)] for value in pixels.getdata()) >= 24,
                f"generation {generation} color absent from the recorded native frame")


def read_recording(directory):
    directory = directory.resolve()
    digests = {}

    def artifact(name):
        require(Path(name).name == name and name not in {"", ".", ".."}, "invalid recording artifact name")
        path = directory / name
        require(path.resolve().parent == directory and path.is_file() and not path.is_symlink(),
                f"missing or linked local recording artifact {name}")
        return path

    def read(name):
        body = artifact(name).read_bytes()
        digests[name] = sha256(body).hexdigest()
        return body

    report = json.loads(read("report.json"))
    require(report["schema"] in {"jterm-gtk-resource-experiment/1", "jterm-native-resource-experiment/1"}
            and report["app"] in {"anvil", "forge", "ember", "frost", "aether"},
            "unknown native resource recording schema or application")
    require(report["status"] == "passed" and not report.get("current_phase"),
            "only completed successful recordings can be verified")
    host = report["host"]
    require(re.fullmatch("[0-9a-f]{64}", report["binary_sha256"])
            and host["executable_sha256"] == report["binary_sha256"]
            and all(re.fullmatch("[0-9a-f]{40}", report[key])
                    for key in ("source_revision", "core_revision")), "missing or inconsistent executable/source identity")
    witness = json.loads(read("witness.json"))
    require(witness == report["witness"] and witness["clock_identity"] == report["clock_identity"],
            "native PTY witness or monotonic clock identity differs")
    cycles, seconds = report["cycles"], report["phase_seconds"]
    final_idle_seconds = report.get("final_idle_seconds", seconds)
    require(natural(cycles) and 0 < cycles <= 100 and 0 < seconds <= 3600,
            "invalid recorded cycle count or phase interval")
    require(type(final_idle_seconds) in (int, float) and seconds <= final_idle_seconds <= 3600,
            "invalid final restored idle interval")
    phases = report["phases"]
    require([(row["cycle"], row["phase"]) for row in phases]
            == [(cycle, name) for cycle in range(1, cycles + 1) for name, _ in PHASES],
            "incomplete or reordered native phase recording")
    require(report["xdamage_status"] in {"available", "unavailable"}, "unknown XDamage scope")

    digest = sha256()
    def samples_from(stream):
        for line in stream:
            digest.update(line)
            yield json.loads(line)

    previous = None
    restored_idle_processes = []
    with artifact("samples.jsonl").open("rb") as stream:
        rows = samples_from(stream)
        for generation, phase in enumerate(phases, 1):
            mode = PHASES[(generation - 1) % len(PHASES)][1]
            measured_seconds = final_idle_seconds if generation == len(phases) else seconds
            previous, processes = verify_phase(
                phase, generation, mode, rows, (host["pid"], host["start_ticks"]),
                (witness["pid"], witness["identity"][1]), measured_seconds, previous,
                report["xdamage_status"] == "available",
            )
            if phase["phase"] == "restored_idle":
                restored_idle_processes.append(dict(
                    cycle=phase["cycle"],
                    processes=restored_process_summary(processes, host["pid"], witness["pid"]),
                ))
            if mode == "idle":
                name = f"cycle-{phase['cycle']:02d}-{phase['phase']}.png"
                matching = [row for row in report["xdamage_positive_controls"]
                            if row.get("generation") == generation and row.get("color_verified") is True
                            and row.get("phase") == phase["phase"] and row.get("color_evidence") == name]
                require(len(matching) == 1, f"missing native color receipt for generation {generation}")
                verify_color(read(name), generation)
        require(next(rows, None) is None, "surplus unclaimed raw samples")
    digests["samples.jsonl"] = digest.hexdigest()
    verify_recovery(report)
    require(report["latest_frame_recovered"] is True, "missing native recovery receipt")
    verify_cleanup(report, json.loads(read("witness-done.json")), json.loads(read("ack.json")))
    declared = directory / "artifact-manifest.json"
    helper_fields = ("launch_helper_sha256", "process_helper_sha256")
    if any(key in report for key in helper_fields):
        require(all(re.fullmatch("[0-9a-f]{64}", report.get(key, "")) for key in helper_fields),
                "invalid native helper identities")
        require(declared.is_file(), "missing recording-time artifact manifest")
    manifest_verified = False
    if declared.exists() or declared.is_symlink():
        manifest = json.loads(artifact(declared.name).read_bytes())
        require(manifest["schema"] == "jterm-native-resource-artifacts/1", "unknown recording manifest schema")
        expected = manifest["files_sha256"]
        require(expected == digests, "recorded artifact digest differs from replay")
        manifest_verified = True

    return dict(
        directory=str(directory), app=report["app"], source_revision=report["source_revision"],
        core_revision=report["core_revision"], binary_sha256=report["binary_sha256"],
        cycles=cycles, phase_seconds=seconds, sampled_rows=sum(phase["samples"] for phase in phases),
        final_idle_seconds=final_idle_seconds,
        accepted_payload_bytes=sum(phase["accepted_payload_bytes"] for phase in phases),
        peak_owned_rss_bytes=max(phase["resources"]["owned_scope_rss_bytes"]["peak"] for phase in phases),
        peak_owned_pss_bytes=max(phase["resources"]["owned_scope_pss_bytes"]["peak"] for phase in phases),
        restored_idle_pss_bytes=[phase["resources"]["owned_scope_pss_bytes"]["median"]
                                 for phase in phases if phase["phase"] == "restored_idle"],
        restored_idle_processes=restored_idle_processes,
        recorded_manifest_verified=manifest_verified, artifact_sha256=digests,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("recording", type=Path, nargs="+", help="completed native resource recording directory")
    args = parser.parse_args()
    verified = []
    for directory in args.recording:
        try:
            verified.append(read_recording(directory))
        except (KeyError, OSError, TypeError, ValueError) as error:
            parser.exit(1, f"{directory}: {error}\n")
    print(json.dumps({"schema": "jterm-native-resource-replay/1", "status": "passed",
                      "recordings": verified}, indent=2))


if __name__ == "__main__":
    main()
