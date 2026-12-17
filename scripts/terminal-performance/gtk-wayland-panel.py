#!/usr/bin/env python3
"""Measure production PTY rendering on a private NVIDIA headless compositor."""

import argparse
import hashlib
import json
import os
import re
import runpy
import subprocess
import tempfile
import time
from pathlib import Path
from statistics import median

GPU = runpy.run_path(str(Path(__file__).with_name("gtk-gpu-panel.py")))
TEST = "pane::transcript_tests::mapped::pty_to_presentation"
STAGES = ("input_to_ready", "ready_to_snapshot", "snapshot_to_presented", "total")


def digest(value):
    return hashlib.sha256(
        json.dumps(value, sort_keys=True, separators=(",", ":")).encode()
    ).hexdigest()


def compositor_evidence(log):
    patterns = [
        r"EGL vendor: NVIDIA\b",
        r"GL vendor: NVIDIA Corporation\b",
        r"GL renderer: NVIDIA[^\n]*",
        r"presentation clock: CLOCK_MONOTONIC(?:_RAW)?, id [14]\b",
    ]
    result = []
    for pattern in patterns:
        match = re.search(pattern, log)
        if not match:
            raise ValueError("Missing NVIDIA compositor or clock evidence")
        result.append(match[0])
    return result


def client_evidence(log, renderer):
    if renderer == "vulkan":
        return GPU["device_evidence"](log, renderer)
    vendor = re.search(r"Vendor: NVIDIA(?: Corporation)?\b", log)
    version = re.search(r"GLSL version: ([^\n]+)", log)
    if not vendor or not version:
        raise ValueError("Missing NVIDIA EGL client evidence")
    return [vendor[0], "GLSL version: " + version[1].strip()]


def parse(log, weston, renderer):
    expected = {"gl": "GskGLRenderer", "vulkan": "GskVulkanRenderer"}[renderer]
    headers = re.findall(
        r"^mapped-renderer (\w+) (MonotonicRaw|Monotonic) (\d+) (\d+)$",
        log,
        re.MULTILINE,
    )
    if len(headers) != 1 or headers[0][0] != expected:
        raise ValueError("Incorrect mapped renderer or clock")
    name, clock, rows, columns = headers[0]
    if not 1 <= int(rows) <= 128 or not 1 <= int(columns) <= 256:
        raise ValueError("Invalid grid")
    if f"test {TEST} ... ok" not in log or "1 passed; 0 failed; 0 ignored;" not in log:
        raise ValueError("Mapped test did not pass")
    samples = [
        list(map(int, match))
        for match in re.findall(
            r"^mapped-sample (\d+) (\d+) (\d+) (\d+) (\d+) (\d+) (\d+)$",
            log,
            re.MULTILINE,
        )
    ]
    record = {
        "renderer": name,
        "clock": clock,
        "grid": [int(rows), int(columns)],
        "device": client_evidence(log, renderer),
        "compositor": compositor_evidence(weston),
        "samples": samples,
    }
    extra = [
        list(map(int, row))
        for row in re.findall(
            r"^mapped-stage (\d+) (\d+) (\d+) (\d+)$", log, re.MULTILINE
        )
    ]
    if extra:
        modes = re.findall(
            r"^mapped-mode (normal|split|burst|stream)$", log, re.MULTILINE
        )
        if len(modes) != 1:
            raise ValueError("Missing or ambiguous input mode")
        record["mode"] = modes[0]
        record["stages"] = extra
    batches = [
        list(map(int, row))
        for row in re.findall(
            r"^mapped-batch (\d+) (\d+) (\d+) (\d+) (\d+) (\d+)$", log, re.MULTILINE
        )
    ]
    if batches:
        record["batches"] = batches
    record["sha256"] = digest(record)
    validate(record, renderer)
    return record


def validate(record, renderer):
    if record["sha256"] != digest({k: v for k, v in record.items() if k != "sha256"}):
        raise ValueError("Record digest mismatch")
    if (
        record["renderer"]
        != {"gl": "GskGLRenderer", "vulkan": "GskVulkanRenderer"}[renderer]
    ):
        raise ValueError("Incorrect renderer")
    if client_evidence("\n".join(record["device"]), renderer) != record["device"]:
        raise ValueError("Incorrect device proof")
    if compositor_evidence("\n".join(record["compositor"])) != record["compositor"]:
        raise ValueError("Incorrect compositor proof")
    clock = (
        "CLOCK_MONOTONIC_RAW, id 4"
        if record["clock"] == "MonotonicRaw"
        else "CLOCK_MONOTONIC, id 1"
    )
    if (
        record["clock"] not in ("Monotonic", "MonotonicRaw")
        or clock not in record["compositor"][-1]
    ):
        raise ValueError("Clock mismatch")
    grid = record["grid"]
    if (
        len(grid) != 2
        or any(type(v) is not int for v in grid)
        or not (1 <= grid[0] <= 128 and 1 <= grid[1] <= 256)
    ):
        raise ValueError("Invalid grid")
    rows = record["samples"]
    if len(rows) != 60 or [r[0] for r in rows] != list(range(60)):
        raise ValueError("Missing, duplicate or reordered responses")
    previous = 0
    for row in rows:
        if len(row) != 7 or any(type(v) is not int or v < 0 for v in row):
            raise ValueError("Invalid sample")
        _, sent, ready, snapshot, presented, refresh, flags = row
        if (
            not previous < sent <= ready <= snapshot <= presented
            or refresh <= 0
            or flags & ~15
        ):
            raise ValueError("Invalid receipt order or flags")
        previous = presented

    if "stages" in record:
        stages = record["stages"]
        if len(stages) != 60 or [r[0] for r in stages] != list(range(60)):
            raise ValueError("Missing or reordered stage observations")
        for index, (sample, stage) in enumerate(zip(rows, stages, strict=True)):
            if len(stage) != 4 or any(type(v) is not int or v < 0 for v in stage):
                raise ValueError("Invalid stage observation")
            if stage[1] < sample[3] or (
                index + 1 < len(rows) and stage[1] > rows[index + 1][1]
            ):
                raise ValueError("After-paint outside the input interval")

    if record.get("mode") in ("burst", "stream"):
        batches = record.get("batches", [])
        if len(batches) != 60 or [r[0] for r in batches] != list(range(60)):
            raise ValueError("Missing or reordered batch observations")
        expected_keys = 3 if record["mode"] == "burst" else 1
        for sample, batch in zip(rows, batches, strict=True):
            if len(batch) != 6 or any(type(v) is not int or v < 0 for v in batch):
                raise ValueError("Invalid batch observation")
            _, last, keys, captures, replacements, consumed = batch
            if (
                not sample[1] <= last <= sample[2]
                or keys != expected_keys
                or (keys == 1) != (last == sample[1])
                or captures == 0
                or replacements > captures
                # At most one successful slot can predate the batch.
                or not 1 <= consumed <= captures - replacements + 1
            ):
                raise ValueError("Invalid batch time, keys or capture counts")
    elif "batches" in record:
        raise ValueError("Unexpected batch observations")


def verify(report):
    if report.get("scope") != "virtual_headless_output" or report["renderer"] not in (
        "gl",
        "vulkan",
    ):
        raise ValueError("Incorrect scope")
    if (
        not re.fullmatch("[0-9a-f]{64}", report["binary"])
        or type(report["trials"]) is not int
        or report["trials"] < 1
        or len(report["runs"]) != report["trials"]
    ):
        raise ValueError("Incomplete report")
    refresh_mhz = report.get("refresh_mhz")
    if refresh_mhz is not None and (
        type(refresh_mhz) is not int or not 1 <= refresh_mhz <= 1_000_000
    ):
        raise ValueError("Invalid refresh rate")
    if report.get("mode", "normal") not in ("normal", "split", "burst", "stream"):
        raise ValueError("Invalid input mode")
    batch_mode = report.get("mode") in ("burst", "stream")
    batch_counts = {case: [] for case in ("echo", "han_append")}
    has_stages = "stages" in report["runs"][0]
    groups = {case: [] for case in ("echo", "han_append")}
    counts = {case: [] for case in groups}
    first = report["runs"][0]
    for record in report["runs"]:
        validate(record, report["renderer"])
        if ("stages" in record) != has_stages:
            raise ValueError("Mixed stage availability")
        if has_stages and record.get("mode") != report.get("mode"):
            raise ValueError("Input mode mismatch")
        if report.get("mode") in ("split", "burst", "stream") and not has_stages:
            raise ValueError("Input mode requires stage observations")
        if refresh_mhz is not None and any(
            abs(row[5] * refresh_mhz - 10**12) > refresh_mhz
            for row in record["samples"]
        ):
            raise ValueError("Presentation refresh does not match requested rate")
        if any(
            record[key] != first[key]
            for key in ("device", "compositor", "clock", "grid")
        ):
            raise ValueError("Device, clock or grid changed during measurement")
        for case, start in [("echo", 0), ("han_append", 30)]:
            values = []
            for _, sent, ready, snapshot, presented, _, _ in record["samples"][
                start + 5 : start + 30
            ]:
                values.append(
                    [
                        ready - sent,
                        snapshot - ready,
                        presented - snapshot,
                        presented - sent,
                    ]
                )
            if has_stages:
                extra = record["stages"][start + 5 : start + 30]
                for values_row, sample, stage in zip(
                    values,
                    record["samples"][start + 5 : start + 30],
                    extra,
                    strict=True,
                ):
                    after = stage[1]
                    values_row.extend([after - sample[3], sample[4] - after])
                counts[case].append([sum(row[i] for row in extra) for i in (2, 3)])
            if batch_mode:
                batches = record["batches"][start + 5 : start + 30]
                for value, sample, batch in zip(
                    values,
                    record["samples"][start + 5 : start + 30],
                    batches,
                    strict=True,
                ):
                    value.append(sample[4] - batch[1])
                batch_counts[case].append(
                    [sum(row[i] for row in batches) for i in (2, 3, 4, 5)]
                )
            groups[case].append(values)
    result = {
        case: {
            stage: {
                "p50_ns": median(median(row[i] for row in run) for run in runs),
                "p95_ns": median(sorted(row[i] for row in run)[23] for run in runs),
            }
            for i, stage in enumerate(
                STAGES
                + (
                    ("snapshot_to_after_paint", "after_paint_to_presented")
                    if has_stages
                    else ()
                )
                + (("last_input_to_presented",) if batch_mode else ())
            )
        }
        for case, runs in groups.items()
    }
    if has_stages:
        for case, value in result.items():
            value["extra_preparations"] = {
                "intermediate_per_process": [v[0] for v in counts[case]],
                "queued_stale_per_process": [v[1] for v in counts[case]],
                "intermediate_total": sum(v[0] for v in counts[case]),
                "queued_stale_total": sum(v[1] for v in counts[case]),
            }
    if batch_mode:
        for case, value in result.items():
            value["batch_work"] = {
                name: sum(row[i] for row in batch_counts[case])
                for i, name in enumerate(
                    ("keys", "captures", "replacements", "consumed")
                )
            }
    return result


def collect(args):
    binary = args.binary.resolve(strict=True)
    report = {
        "scope": "virtual_headless_output",
        "renderer": args.renderer,
        "binary": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "trials": args.trials,
        "runs": [],
    }
    if args.refresh_mhz is not None:
        report["refresh_mhz"] = args.refresh_mhz
    report["mode"] = next(
        (mode for mode in ("split", "burst", "stream") if getattr(args, mode, False)),
        "normal",
    )
    for _ in range(args.trials):
        with tempfile.TemporaryDirectory(prefix="jterm-private-wayland-") as directory:
            path = Path(directory)
            env = dict(os.environ)
            for key in (
                "DISPLAY",
                "WAYLAND_DISPLAY",
                "WAYLAND_SOCKET",
                "XAUTHORITY",
                "SWAYSOCK",
                "WAYLAND_DEBUG",
            ):
                env.pop(key, None)
            for mode in ("split", "burst", "stream"):
                env.pop("JTERM_TEST_" + mode.upper(), None)
            if report["mode"] != "normal":
                env["JTERM_TEST_" + report["mode"].upper()] = "1"
            env.update(
                XDG_RUNTIME_DIR=directory,
                XDG_CACHE_HOME=str(path / "cache"),
                GSETTINGS_BACKEND="memory",
            )
            if args.library_path:
                env["LD_LIBRARY_PATH"] = args.library_path
            command = [
                str(args.weston.resolve(strict=True)),
                "--backend=headless",
                "--renderer=gl",
                "--shell=kiosk",
                "--width=1152",
                "--height=820",
                "--no-config",
                "--socket=jterm-private",
                "--idle-time=0",
                "--log=" + str(path / "weston.log"),
            ]
            if args.refresh_mhz is not None:
                command.append(f"--refresh-rate={args.refresh_mhz}")
            with (path / "server.log").open("w") as serverlog:
                server = subprocess.Popen(
                    command, env=env, stdout=serverlog, stderr=subprocess.STDOUT
                )
                try:
                    deadline = time.monotonic() + 15
                    while not (path / "jterm-private").is_socket():
                        if server.poll() is not None or time.monotonic() >= deadline:
                            raise RuntimeError("Private compositor failed to start")
                        time.sleep(0.025)
                    env.update(
                        WAYLAND_DISPLAY="jterm-private",
                        JTERM_TEST_WAYLAND_SOCKET="jterm-private",
                        GDK_BACKEND="wayland",
                        GTK_A11Y="none",
                        GSK_RENDERER=args.renderer,
                        JTERM_GTK_PRESENTATION_TRACE="1",
                        GDK_DEBUG="opengl" if args.renderer == "gl" else "vulkan",
                        GDK_DISABLE="vulkan" if args.renderer == "gl" else "gl",
                    )
                    result = subprocess.run(
                        [str(binary), "--ignored", "--exact", TEST, "--nocapture"],
                        env=env,
                        capture_output=True,
                        check=False,
                        text=True,
                        timeout=90,
                    )
                    if result.returncode:
                        raise RuntimeError(
                            f"Mapped probe exited with status {result.returncode}"
                        )
                    if server.poll() is not None:
                        raise RuntimeError(
                            "Private compositor exited during measurement"
                        )
                    report["runs"].append(
                        parse(
                            result.stdout + "\n" + result.stderr,
                            (path / "weston.log").read_text(),
                            args.renderer,
                        )
                    )
                finally:
                    if server.poll() is not None and server.returncode != 0:
                        raise RuntimeError(
                            f"Private compositor exited with status {server.returncode}"
                        )
                    if server.poll() is None:
                        server.terminate()
                        try:
                            code = server.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            server.kill()
                            server.wait()
                            raise RuntimeError("Private compositor did not stop")
                        if code not in (0, -15):
                            raise RuntimeError(
                                f"Private compositor cleanup exited with status {code}"
                            )
    report["summary"] = verify(report)
    with args.output.open("x") as stream:
        json.dump(report, stream, separators=(",", ":"))
    return report["summary"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verify", type=Path, nargs="+")
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--renderer", choices=("gl", "vulkan"))
    parser.add_argument("--weston", type=Path)
    parser.add_argument("--library-path")
    parser.add_argument("--refresh-mhz", type=int)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--burst", action="store_true", help="measure three-key bursts")
    modes.add_argument(
        "--stream", action="store_true", help="measure input during continuous output"
    )
    modes.add_argument(
        "--split", action="store_true", help="measure deliberately fragmented replies"
    )
    parser.add_argument("--trials", type=int, default=3)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.verify:
        result = {}
        identity = None
        for path in args.verify:
            report = json.loads(path.read_text())
            summary = verify(report)
            if report.get("summary") != summary or report["renderer"] in result:
                raise ValueError("Summary mismatch or duplicate backend")
            first = report["runs"][0]
            current = (
                report["binary"],
                first["grid"],
                first["compositor"],
                report.get("refresh_mhz"),
                report.get("mode", "normal"),
            )
            if identity is not None and identity != current:
                raise ValueError("Different binaries, grids or compositors")
            identity = current
            result[report["renderer"]] = summary
    else:
        if (
            not all(
                (
                    args.binary,
                    args.renderer,
                    args.weston,
                    args.output,
                )
            )
            or (args.refresh_mhz is not None and not 1 <= args.refresh_mhz <= 1_000_000)
            or args.trials < 1
            or args.output.exists()
        ):
            parser.error(
                "Provide binary, renderer, weston, positive trials and fresh output"
            )
        result = collect(args)
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
