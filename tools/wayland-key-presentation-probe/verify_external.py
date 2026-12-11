#!/usr/bin/env python3
"""Strict external PTY-to-presentation evidence; not an admission-time trace."""
import json
from pathlib import Path
import sys

from cohort import samples
from burst import descriptor, payload
from presentation_feedback import hardware_timing_reported
from verify import events, presented_commits, require

root = Path(sys.argv[1])
read = lambda name: json.loads((root / name).read_text())
identity = read("identity.json")
build = identity["build"]
require(build["project"] == "native_rectangle_probe" and build["status"] == "passed",
        "missing exact fixture build provenance")
require(read("launch.json")["app_exit"] == 0, "did not exit cleanly")
owner = read("pty-owner.json")
require(owner["pid"] == owner["pgrp"] == owner["foreground_pgrp"] != identity["app_pid"],
        "PTY witness was not foreground")
pointer = read("focus-preamble.json")
require(pointer["protocol_button272"] is True, "expected traced pane focus click")
commands = read("input-dispatch.json")
reads = read("vt-output.json")
evdev = read("keyboard-transport.json")["press_evdev_codes"]
expected = list(samples())
require(evdev == [code for _, code, _ in expected] == [k["evdev_code"] for k in commands],
        "key cohort differs")
require([(k["key"], k["evdev_code"], k["marker"]) for k in commands] == expected
        and len(reads) == len(expected) == len({k["marker"] for k in commands}),
        "missing expected unique markers")
commits = presented_commits(events(root / "protocol.jsonl"), identity["app_pid"])
result = []
for command, echo in zip(commands, reads, strict=True):
    key, marker = command["key"], command["marker"]
    require((key, marker) == (echo["key"], echo["marker"]), "PTY witness marker differs")
    require(len(bytes.fromhex(echo["stream_hex"])) > 0, "missing PTY marker output")
    require(echo["burst"] == descriptor(payload(marker)), "loaded PTY input differs by arm")
    matches = [tx for tx in commits if tx["commit"].get("marker_valid")
               and tx["commit"].get("marker") == marker]
    require(len(matches) == 1, f"no unique presented buffer for marker {marker}")
    tx, = matches
    frame, timing = tx["commit"], tx["timing"]
    samples = frame["sample_bgr"]
    require(len(samples) == 24 and all(x in ([0, 0, 0], [250, 250, 250]) for x in samples),
            "submitted buffer marker is not the expected palette or width")
    decoded = sum(1 << bit for bit, pixel in enumerate(samples) if pixel == [250, 250, 250])
    require(decoded == marker, "submitted buffer does not contain the key marker")
    require(command["requested_ns"] <= echo["pty_read_ns"] <= echo["before_write_ns"]
            <= echo["before_marker_write_ns"] <= frame["ns"] <= timing["timestamp_ns"],
            "CLOCK_MONOTONIC stage order differs")
    require(tx.get("output_object", 0) > 0, "presented frame lacks output association")
    result.append({
        "key": key, "marker": hex(marker), "surface": frame["id"], "commit": frame["commit"],
        "requested_ns": command["requested_ns"], "pty_read_ns": echo["pty_read_ns"],
        "pty_write_started_ns": echo["before_write_ns"], "commit_ns": frame["ns"],
        "pty_marker_write_ns": echo["before_marker_write_ns"], "burst": echo["burst"],
        "presented_ns": timing["timestamp_ns"], "refresh_ns": timing["refresh_ns"],
        "feedback_flags": timing["flags"], "hardware_timing": hardware_timing_reported(timing["flags"]),
    })
require(len({(x["surface"], x["commit"]) for x in result}) == len(result), "reused commit")
trace = events(root / "application.log", "JTERM_GTK_PRESENTATION_TRACE ")
print(json.dumps({
    "status": "external_markers_and_wayland_presentation_verified",
    "in_process_admission": "unavailable" if not trace else "recorded_not_checked_by_this_verifier",
    "physical_display": False, "clock": "CLOCK_MONOTONIC", "rows": result,
    "source_revision": build["source_revision"],
    "binary_sha256": build["binaries"]["native_rectangle_probe"]["sha256"],
}, indent=2))
