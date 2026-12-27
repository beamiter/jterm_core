#!/usr/bin/env python3
"""Compare Vim JSON encoding paths or capture live protocol measurements.

The default mode isolates serialization and envelope assembly on frozen paint
frames. Each CPU measurement also includes a fresh Vim's startup and fixture
decoding, amortized over iterations. --state-samples measures forced snapshots
of a live quickfix list, including any trimming needed for the byte budget.
--cursor-samples measures the initial paint and real cursor deltas in Vim.
Run from any directory; Vim and the frame-capture harness need local sockets.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import resource
import statistics
import subprocess
import tempfile
import time

import test_bridge
from test_bridge import Editor, VIM


# Deliberately model only the encoding passes removed by the optimization.
# Prebuilt dictionaries exclude source rendering and row grouping. Old paths
# retain their duplicate JSON encoding; new paths append the numeric envelope.
SERIALIZER = r'''vim9script
var sample = json_decode(join(readfile($JTERM_BENCH_FIXTURES), "\n"))[str2nr($JTERM_BENCH_SAMPLE)]
var modern = sample.modern
var optimized = $JTERM_BENCH_OPTIMIZED == '1'
var sink = 0
var frame = sample.frame
var delta = copy(sample.delta)
var legacy = copy(frame)
legacy.revision = 100
legacy.protocol = 1
legacy.seq = 200
var outgoing = copy(delta)
outgoing.protocol = 1
outgoing.seq = 200
# Check the modeled envelopes before timing the repeated encoding path.
var fullJson = json_encode(frame)
var deltaJson = json_encode(delta)
assert_equal(legacy, json_decode(strpart(fullJson, 0, strlen(fullJson) - 1)
  .. ',"revision":100,"protocol":1,"seq":200}'))
assert_equal(outgoing, json_decode(strpart(deltaJson, 0, strlen(deltaJson) - 1)
  .. ',"protocol":1,"seq":200}'))
if !empty(v:errors)
  cquit
endif
for n in range(str2nr($JTERM_BENCH_ITERATIONS))
  var encoded = json_encode(frame)
  if modern || !optimized
    for row in sample.rows
      sink += strlen(json_encode(row))
    endfor
  endif
  if modern
    var encodedDelta = json_encode(delta)
    if optimized
      sink += strlen(strpart(encodedDelta, 0, strlen(encodedDelta) - 1)
        .. ',"protocol":1,"seq":200}' .. "\n")
    else
      sink += strlen(json_encode(outgoing) .. "\n")
    endif
  elseif optimized
    sink += strlen(strpart(encoded, 0, strlen(encoded) - 1)
      .. ',"revision":100,"protocol":1,"seq":200}' .. "\n")
  else
    sink += strlen(json_encode(legacy) .. "\n")
  endif
endfor
qa!
'''


def cpu_ns(pid: int):
    # Unlike /proc/<pid>/stat's scheduler ticks, schedstat has enough
    # precision for individual sub-10 ms samples on Linux.
    try:
        return int(Path(f"/proc/{pid}/schedstat").read_text().split()[0]) or None
    except (OSError, ValueError, IndexError):
        return None


def cursor_frames(root: Path, windows: int, samples: int, *, near_budget: bool = False):
    """Capture a keyframe and real cursor deltas, also used for Rust replay."""
    root.mkdir()
    editor = Editor(root, authenticate=False)
    try:
        editor.send({"action": "auth", "token": editor.token, "protocol": 1,
                     "render_protocol": 9})
        editor.wait(lambda message: message.get("event") == "state")
        text = "汉字" * 20 if windows == 1 else "文字e\u0301😀 hello rust"
        if near_budget:
            text = "é" * 94
        editor.file.write_text("".join(
            f'let v_{n:04d} = "{text}";\n' for n in range(1, 501)), encoding="utf-8")
        editor.ex("edit! | syntax on | setfiletype rust")
        editor.ex("set nowrap number norelativenumber cursorline nocursorcolumn scrolloff=0")
        editor.ex("highlight CursorLine guibg=#223344")
        if windows == 2:
            editor.request("split", vertical=True)
        editor.ex("normal! 240Gzt")
        pid = editor.process.pid
        start_cpu = cpu_ns(pid)
        start = time.perf_counter_ns()
        frame = editor.gui_frame()
        elapsed, end_cpu = time.perf_counter_ns() - start, cpu_ns(pid)
        if not frame["supported"] or len(frame["windows"]) != windows or frame["topline"] != 240:
            raise RuntimeError(f"Unexpected decoder fixture: {frame.get('fallback_reason')}")
        if any(bool(window["overscan"]) == near_budget for window in frame["windows"]):
            raise RuntimeError("Unexpected overscan retention for this fixture")
        initial_runs = frame["runs"]
        yield frame, elapsed, (end_cpu - start_cpu if None not in (start_cpu, end_cpu) else None)
        moves = (("l", 240, 1), ("j", 241, 1), ("k", 240, 1), ("h", 240, 0))
        for index in range(samples):
            key, line, byte = moves[index % len(moves)]
            changed = [0, 1] if key in "jk" else []
            previous = frame
            start_cpu = cpu_ns(pid)
            start = time.perf_counter_ns()
            editor.keys(key)
            frame = editor.wait(lambda message:
                message.get("event") in ("render", "render_delta")
                and message["revision"] > previous["revision"])
            elapsed, end_cpu = time.perf_counter_ns() - start, cpu_ns(pid)
            if (not frame["supported"] or frame["revision"] != previous["revision"] + 1
                    or (frame["cursor"]["line"], frame["cursor"]["byte_column"]) != (line, byte)
                    or any(frame[key] != previous[key] for key in
                           ("window", "buffer", "changedtick", "topline", "leftcol", "view"))):
                raise RuntimeError("Unexpected cursor position or source change")
            if (index + 1) % 120 == 0:
                # The periodic keyframe falls at the end of a full l/j/k/h cycle.
                if frame["event"] != "render" or frame["runs"] != initial_runs:
                    raise RuntimeError("Expected the original rows in the periodic keyframe")
            elif (frame["event"] != "render_delta" or frame["base_revision"] != previous["revision"]
                  or [update["row"] for update in frame["row_updates"]] != changed):
                raise RuntimeError("Unexpected cursor delta")
            yield frame, elapsed, (end_cpu - start_cpu if None not in (start_cpu, end_cpu) else None)
    finally:
        editor.close()


def measure_cursor(root: Path, windows: int, samples: int, *, near_budget: bool = False) -> dict:
    frames = cursor_frames(root, windows, samples, near_budget=near_budget)
    _, initial, initial_cpu = next(frames)
    timings, cpu = [], []
    for _, elapsed, used in frames:
        timings.append(elapsed / 1e6)
        if used is not None:
            cpu.append(used / 1e6)
    return {"windows": windows, "near_budget": near_budget, "initial_ms": initial / 1e6,
            "initial_vim_cpu_ms": initial_cpu / 1e6 if initial_cpu is not None else None,
            "median_move_ms": statistics.median(timings),
            "mean_move_vim_cpu_ms": statistics.mean(cpu) if len(cpu) == samples else None}


def capture_fixture(root: Path, windows: int, protocol: int) -> dict:
    root.mkdir()
    editor = Editor(root, authenticate=False)
    try:
        editor.send({"action": "auth", "token": editor.token, "protocol": 1,
                     "render_protocol": protocol})
        editor.wait(lambda message: message.get("event") == "state")
        editor.file.write_text("".join(
            f'let value = "中文é😀"; // sample {line:06d}\n' for line in range(500)),
            encoding="utf-8")
        editor.ex("edit! | syntax on | setfiletype rust")
        if windows == 2:
            editor.request("split", vertical=True)
        frame = editor.gui_frame()
        if not frame["supported"] or len(frame["windows"]) != windows:
            raise RuntimeError(f"Unexpected paint fixture: {frame.get('fallback_reason')}")
        for key in ("seq", "protocol", "revision"):
            frame.pop(key, None)
        rows = [[run for run in frame["runs"] if run["row"] == row]
                for row in range(frame["rows"])]
        delta = {**frame, "event": "render_delta", "revision": 100,
                 "base_revision": 99, "row_updates": []}
        del delta["runs"]
        return {"windows": windows, "modern": protocol == 7,
                "frame": frame, "rows": rows, "delta": delta}
    finally:
        editor.close()


def measure(iterations: int, rounds: int, windows: list[int],
            temp_dir: Path | None = None, fixtures_output: Path | None = None) -> dict:
    with tempfile.TemporaryDirectory(prefix="vim9-serialization-", dir=temp_dir) as directory:
        root = Path(directory)
        fixtures = [capture_fixture(root / f"source-{count}-{protocol}", count, protocol)
                    for count in windows for protocol in (1, 7)]
        fixture_bytes = json.dumps(fixtures, ensure_ascii=False).encode("utf-8")
        fixture_path = root / "fixtures.json"
        fixture_path.write_bytes(fixture_bytes)
        if fixtures_output:
            fixtures_output.write_bytes(fixture_bytes)
        script = root / "serialize.vim"
        script.write_text(SERIALIZER, encoding="utf-8")
        samples = []
        for round_number in range(rounds):
            for index, fixture in enumerate(fixtures):
                order = (False, True) if round_number % 2 == 0 else (True, False)
                for optimized in order:
                    env = {**os.environ, "JTERM_BENCH_FIXTURES": str(fixture_path),
                           "JTERM_BENCH_SAMPLE": str(index),
                           "JTERM_BENCH_OPTIMIZED": str(int(optimized)),
                           "JTERM_BENCH_ITERATIONS": str(iterations)}
                    before = resource.getrusage(resource.RUSAGE_CHILDREN)
                    subprocess.run([str(VIM), "-Nu", "NONE", "-i", "NONE", "-n", "-es",
                                    "-S", str(script)], env=env, check=True,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                    after = resource.getrusage(resource.RUSAGE_CHILDREN)
                    cpu = (after.ru_utime - before.ru_utime
                           + after.ru_stime - before.ru_stime)
                    samples.append({"windows": fixture["windows"], "modern": fixture["modern"],
                                    "optimized": optimized, "round": round_number,
                                    "cpu_us_per_frame": cpu * 1_000_000 / iterations})
        summary = []
        for count in windows:
            for modern in (False, True):
                medians = [statistics.median(sample["cpu_us_per_frame"] for sample in samples
                           if sample["windows"] == count and sample["modern"] == modern
                           and sample["optimized"] == optimized and sample["round"] > 0)
                           for optimized in (False, True)]
                old, new = medians
                summary.append({"windows": count, "protocol": 7 if modern else 1,
                                "old_median_cpu_us": old, "new_median_cpu_us": new,
                                "reduction_percent": 100 * (1 - new / old) if old else None})
        return {
            "scope": __doc__, "measurement": "per-child getrusage user+system CPU",
            "iterations": iterations, "rounds": rounds, "warmup_rounds": 1,
            "ordering": "old/new on even rounds; new/old on odd rounds",
            "workload": "500 Rust source lines, Unicode and combining marks; frozen visible frames",
            "delta": "cursor-only: empty row_updates with unchanged overscan",
            "runtime": str(test_bridge.RUNTIME),
            "runtime_sha256": hashlib.sha256(test_bridge.RUNTIME.read_bytes()).hexdigest(),
            "fixture_sha256": hashlib.sha256(fixture_bytes).hexdigest(),
            "serializer_sha256": hashlib.sha256(SERIALIZER.encode()).hexdigest(),
            "vim": subprocess.check_output([str(VIM), "--version"], text=True).splitlines()[0],
            "samples": samples, "summary": summary,
        }


def measure_state(root: Path, samples: int) -> list[dict]:
    editor = Editor(root)
    try:
        results = []
        for character in ('x', '汉', '😀', '"'):
            editor.ex("call setqflist(map(range(1, 256), {_, n -> {'filename': 'main.txt', "
                      "'lnum': n, 'col': 1, 'text': repeat('" + character + "', 2048), "
                      "'type': 'E'}}))")
            timings, cpu = [], []
            message = character * 2048
            for _ in range(samples):
                start_cpu = cpu_ns(editor.process.pid)
                start = time.perf_counter_ns()
                state = editor.snapshot()
                timings.append((time.perf_counter_ns() - start) / 1e6)
                end_cpu = cpu_ns(editor.process.pid)
                if start_cpu is not None and end_cpu is not None:
                    cpu.append((end_cpu - start_cpu) / 1e6)
                rows = state["diagnostics"]
                omitted = state["diagnostics_omitted"]
                if (not rows or len(rows) + omitted != 256
                        or state["diagnostics_truncated"] is not (omitted > 0)
                        or any(row["line"] != i or row["text"] != message
                               for i, row in enumerate(rows, 1))):
                    raise AssertionError("Unexpected quickfix prefix or omission count")
            results.append({"character": character, "retained": len(rows), "omitted": omitted,
                            "median_vim_cpu_ms": statistics.median(cpu) if len(cpu) == samples else None,
                            "median_snapshot_ms": statistics.median(timings)})
        return results
    finally:
        editor.close()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--iterations", type=int, default=400)
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--windows", type=int, nargs="+", choices=(1, 2), default=[1, 2])
    parser.add_argument("--runtime", type=Path, help="Bridge used to capture real events")
    parser.add_argument("--temp-dir", type=Path, help="Parent directory for automatically cleaned temporary files")
    parser.add_argument("--fixtures-output", type=Path, help="Optionally retain the exact JSON fixtures")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--decoder-frames", action="store_true",
                      help="Emit protocol 9 paint events as JSON lines for Rust replay and exit")
    mode.add_argument("--state-samples", type=int,
                      help="Time this many live state requests per quickfix fixture and exit")
    mode.add_argument("--cursor-samples", type=int,
                      help="Time a keyframe and this many l/j/k/h moves per fixture and exit")
    args = parser.parse_args()
    if not VIM:
        parser.error("Install Vim 9 or set VIM9_TEST_VIM")
    if args.iterations < 1 or args.rounds < 2:
        parser.error("Use positive --iterations and at least two --rounds (first is warmup)")
    if args.temp_dir and not args.temp_dir.is_dir():
        parser.error("--temp-dir must name an existing directory")
    if args.runtime:
        if not args.runtime.is_file():
            parser.error("--runtime must name an existing bridge.vim file")
        test_bridge.RUNTIME = args.runtime.resolve()
    windows = list(dict.fromkeys(args.windows))
    if args.cursor_samples is not None:
        if args.cursor_samples < 4 or args.cursor_samples % 4:
            parser.error("--cursor-samples must be a positive multiple of four")
        with tempfile.TemporaryDirectory(dir=args.temp_dir) as directory:
            results = [measure_cursor(Path(directory) / str(n), n, args.cursor_samples)
                       for n in windows]
            if 1 in windows:
                results.append(measure_cursor(Path(directory) / "budget", 1, args.cursor_samples,
                                              near_budget=True))
            print(json.dumps({"runtime": str(test_bridge.RUNTIME), "samples": args.cursor_samples,
                              "results": results}, indent=2))
        return
    if args.state_samples is not None:
        if args.state_samples < 1:
            parser.error("--state-samples must be positive")
        with tempfile.TemporaryDirectory(prefix="jterm-vim-state-", dir=args.temp_dir) as directory:
            print(json.dumps({"runtime": str(test_bridge.RUNTIME), "samples": args.state_samples,
                              "results": measure_state(Path(directory), args.state_samples)},
                             ensure_ascii=False, indent=2))
        return
    if args.decoder_frames:
        with tempfile.TemporaryDirectory(dir=args.temp_dir) as directory:
            for count in windows:
                for frame, _, _ in cursor_frames(Path(directory) / str(count), count, 2):
                    print(json.dumps(frame, ensure_ascii=False, separators=(",", ":")))
        return
    result = measure(args.iterations, args.rounds, windows, args.temp_dir, args.fixtures_output)
    print(json.dumps(result, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
