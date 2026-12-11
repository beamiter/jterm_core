#!/usr/bin/env python3
"""Compare native VT ingestion with matched inputs and cell-state checks."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import random
import re
import resource
import statistics
import subprocess
import tempfile


HISTORY_LIMIT = 1024


def workloads(extended_history=False, dense_cjk=False, archive_variability=False,
              complex_unicode=False, sustained_history=False):
    ascii_ = "INFO worker wrote page at sequence 0042 and returned to the queue."
    styled = "\x1b[1;38;2;173;122;51mNOTICE\x1b[0m " + ascii_
    unicode = "\x1b[1;38;2;51;122;173m倉庫 café e\u0301 界🙂\x1b[0m " * 4

    def redraw(line):
        frame = "\x1b[H" + "\r\n".join(f"{row:02d} {line}" for row in range(40))
        return (frame * 8).encode()

    def scroll(line):
        return "".join(f"{row:04d} {line}\r\n" for row in range(512)).encode()

    def retained(line):
        return (b"\x1b[3J\x1b[H" + scroll(line), 0, 473)

    streams = {
        "ascii-redraw": (redraw(ascii_), 69, 0),
        "styled-redraw": (redraw(styled), 76, 0),
        "unicode-redraw": (redraw(unicode), 71, 0),
        "ascii-scroll": (scroll(ascii_), 0, 0),
        "styled-scroll": (scroll(styled), 0, 0),
        "retained-scroll": retained(styled),
    }
    if extended_history:
        spans = ("worker \x1b[38;2;170;125;70m503 retry\x1b[0m for "
                 "\x1b[1mhttps://example.test\x1b[0m at "
                 "\x1b[38;2;50;130;190m2026-12-10T02:17Z\x1b[0m waiting for another slot")
        dense = "".join(f"\x1b[38;2;{60 + index % 2 * 100};80;120m{character}"
                        for index, character in enumerate("0123456789abcdefghijklmnopqrstuvwxyz"))
        streams.update({
            "retained-ascii": retained(ascii_),
            "retained-styled-spans": retained(spans),
            "retained-dense-styles": retained(dense + "\x1b[0m"),
            "retained-unicode": retained(unicode),
        })
    cjk = "终端日志仓库构建审查状态数据输出批量写入成功"
    unicode_style = "\x1b[1;38;2;51;122;173m"
    clusters = unicode_style + "👩\u200d💻🏳\ufe0f\u200d🌈 e\u0301 ♥\ufe0f 👍🏽 🇨🇳 " * 4 + "\x1b[0m"
    if dense_cjk:
        styled_cjk = f"{unicode_style}{cjk}\x1b[0m"
        streams.update({
            "cjk-redraw": (redraw(styled_cjk), 3 + 2 * len(cjk), 0),
            "retained-cjk": retained(styled_cjk),
        })
    if archive_variability:
        alphabet = cjk + "文本窗口会话权限网络模型记录操作"
        for name, replacements in (("fixed-shape-fields", 4), ("fixed-shape-entropy", len(cjk))):
            rng = random.Random(20261210)
            prefix = cjk[:len(cjk) - replacements]
            lines = ["\x1b[3J\x1b[H"]
            for row in range(512):
                changed = "".join(rng.choices(alphabet, k=replacements))
                lines.append(f"{row:04d} {unicode_style}{prefix}{changed}\x1b[0m\r\n")
            streams[name] = ("".join(lines).encode(), 0, 473)
    if complex_unicode:
        streams.update({
            "non-cjk-history": retained(unicode_style + "Ελλάδα café e\u0301 Журнал 🙂 " * 3 + "\x1b[0m"),
            "cluster-history": retained(clusters),
        })
        rng = random.Random(873948)
        letters = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"
        marks = tuple(chr(codepoint) for codepoint in range(0x0300, 0x0370))
        lines = ["\x1b[3J\x1b[H"]
        for row in range(512):
            text = "".join(rng.choice(letters) + "".join(rng.sample(marks, 3)) for _ in range(14))
            lines.append(f"{row:04d} {unicode_style}{text}\x1b[0m\r\n")
        streams["cluster-entropy-history"] = ("".join(lines).encode(), 0, 473)

        rng = random.Random(29_271_103)
        emoji = ("👩‍💻", "👩‍🔬", "🏳️‍🌈", "♥️", "❤️", "👍🏽", "🇨🇳", "🇨🇭",
                 "👨‍👩‍👧‍👦", "🧑🏿‍🚀", "✌🏽", "☝🏼")

        def emoji_rows(count, indent=0, suffix=""):
            padding = " " * indent
            return [f"{row:04d} {padding}{unicode_style}" + " ".join(rng.choices(emoji, k=12))
                    + "\x1b[0m" + suffix for row in range(count)]

        frame = "\x1b[H" + "\r\n".join(emoji_rows(40))
        streams["mixed-emoji-redraw"] = ((frame * 8).encode(), 40, 0)
        history = ("\r\n".join(emoji_rows(512)) + "\r\n").encode()
        streams["mixed-emoji-history"] = (b"\x1b[3J\x1b[H" + history, 0, 473)
        if sustained_history:
            streams["sustained-history-mixed-emoji"] = (history, 0, HISTORY_LIMIT)

        rng = random.Random(408329)
        frames = ["\x1b[H" + "\r\n".join(emoji_rows(40, frame % 3, "\x1b[K"))
                  for frame in range(8)]
        streams["changing-emoji-redraw"] = ("".join(frames).encode(), 41, 0)

        rng = random.Random(648203)
        heads = tuple("👩👨🧑👧👦👵👴")
        tails = tuple("💻🔬🚀🎨🔧🍳⚕🏫🏭🍼🛠📚🚒💼🧪🔭🎓🎸🔦🧰")
        modifiers = ("", "🏻", "🏼", "🏽", "🏾", "🏿")
        separators = ("y", "Z", "é", " ", "界")
        frames = []
        for _ in range(5):
            lines = ["\x1b[H"]
            for row in range(39):
                lines.append(" " * rng.randrange(0, 9))
                for column in range(14):
                    lines.extend((rng.choice(heads), rng.choice(modifiers), "\u200d", rng.choice(tails)))
                    if (column + row) % 4 == 0:
                        lines.append(rng.choice(separators))
                lines.append("\r\n")
            frames.append("".join(lines))
        streams["high-cardinality-emoji-redraw"] = ("".join(frames).encode(), 0, 0)

        frame = "\x1b[H" + "\r\n".join(["👩🏽\u200d🔬 phase text"] * 40)
        streams["singleton-annotation-redraw"] = ((frame * 8).encode(), 13, 0)
    if sustained_history:
        # Each repeat appends 512 lines. Even the 1 MiB minimum gives
        # enough repeats to fill the history and exercise eviction.
        for name, line in (
            ("ascii", ascii_),
            ("styled", styled),
            ("cjk", f"{unicode_style}{cjk}\x1b[0m"),
            ("clusters", clusters),
        ):
            streams[f"sustained-history-{name}"] = (scroll(line), 0, HISTORY_LIMIT)
        message = "Ενημέρωση café e\u0301 — журнал сохранён 🙂"
        for name, payload in (
            ("repeated-utf8", (message + "\r\n") * 512),
            ("changing-utf8", "".join(f"{message} {row:04d}\r\n" for row in range(512))),
        ):
            streams[f"sustained-history-{name}"] = (payload.encode(), 0, HISTORY_LIMIT)
        lead = "\x1b[1;38;2;51;122;173mΕνημέρωση café e\u0301\x1b[0m "
        finish = "倉庫 — журнал сохранён 🙂\x1b[0m\r\n"
        for name, changing in (("repeated", False), ("changing", True)):
            payload = "".join(
                f"{row:04d} {lead}\x1b[38;2;175;120;45m{row if changing else 0:04d} {finish}"
                for row in range(512)
            ).encode()
            streams[f"sustained-history-{name}-styled-utf8"] = (payload, 0, HISTORY_LIMIT)
    return streams


def digest(data):
    return hashlib.sha256(data).hexdigest()


def smt_siblings(cpu):
    topology = Path(f"/sys/devices/system/cpu/cpu{cpu}/topology/thread_siblings")
    if not topology.is_file():
        return []
    mask = int(topology.read_text().strip().replace(",", ""), 16)
    return [sibling for sibling in range(mask.bit_length())
            if sibling != cpu and mask & (1 << sibling)]


def cpu_ticks(cpus):
    if not cpus:
        return {}
    wanted = {f"cpu{cpu}": cpu for cpu in cpus}
    result = {}
    for line in Path("/proc/stat").read_text().splitlines():
        name, *values = line.split()
        if name in wanted:
            # guest and guest_nice are already included in user and nice.
            total = sum(map(int, values[:8]))
            busy = total - int(values[3]) - int(values[4])
            result[wanted[name]] = (busy, total)
    return result


def run_once(binary, path, repeats, col_expected, history):
    command = [binary, path, str(repeats), str(history)]
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    line = subprocess.check_output(command, text=True, timeout=60).strip()
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    cpu_ns = round((after.ru_utime - before.ru_utime + after.ru_stime - before.ru_stime) * 1e9)
    elapsed, row, col, pending, checksum, peak_rss = line.split(",")
    state = {"row": int(row), "col": int(col), "pending_wrap": int(pending), "cells": checksum}
    if (int(elapsed) <= 0 or int(peak_rss) <= 0 or state["row"] != 39 or state["col"] != col_expected
            or state["pending_wrap"] != 0 or not re.fullmatch(r"[0-9a-f]{16}", checksum)):
        raise ValueError(f"invalid receipt from {binary}: {line}")
    return int(elapsed), cpu_ns, int(peak_rss), state


def compare(args, binaries, reference, report, streams):
    with tempfile.TemporaryDirectory(prefix="jterm-peer-corpus-") as work:
        for name, (data, col, history) in streams.items():
            if args.without_history:
                history = 0
            path = Path(work) / name
            path.write_bytes(data)
            repeats = (args.mib * 1024 * 1024 + len(data) - 1) // len(data)
            total = len(data) * repeats
            measurements = {key: [] for key in binaries}
            cpu_measurements = {key: [] for key in binaries}
            peaks = {key: [] for key in binaries}
            results = report["workloads"][name] = {
                "payload_sha256": digest(data), "payload_bytes": len(data),
                "repeats": repeats, "measured_bytes": total, "history_rows": history,
                "timings_ns": measurements, "child_process_cpu_ns": cpu_measurements, "peak_rss_kib": peaks,
            }
            states = results["states"] = {}
            siblings = report["smt_siblings"]
            sibling_ticks = results["smt_sibling_ticks"] = []
            order = list(binaries)
            for trial in range(args.trials):
                before = cpu_ticks(siblings)
                for key in order:
                    elapsed, cpu_ns, peak, state = run_once(binaries[key], path, repeats, col, history)
                    measurements[key].append(elapsed)
                    cpu_measurements[key].append(cpu_ns)
                    peaks[key].append(peak)
                    if key in states and states[key] != state:
                        raise RuntimeError(f"{name}: {key} produced a different state on trial {trial + 1}")
                    states[key] = state
                after = cpu_ticks(siblings)
                sibling_ticks.append({
                    cpu: {"busy": after[cpu][0] - before[cpu][0],
                          "total": after[cpu][1] - before[cpu][1]}
                    for cpu in siblings if cpu in before and cpu in after
                })
                if states["jterm"] != states[reference]:
                    raise RuntimeError(f"{name}: cell or cursor mismatch: {states}")
                order.reverse()
            results["mib_per_second"] = {
                key: (total / (1024 * 1024)) * 1e9 / statistics.median(values)
                for key, values in measurements.items()
            }
            results["cpu_mib_per_second"] = {
                key: (total / (1024 * 1024)) * 1e9 / statistics.median(values)
                for key, values in cpu_measurements.items()
            }
            results["median_paired_cpu_throughput_ratio"] = statistics.median(
                reference_ns / jterm_ns for reference_ns, jterm_ns in
                zip(cpu_measurements[reference], cpu_measurements["jterm"])
            )
            results["median_paired_throughput_ratio"] = statistics.median(
                reference_ns / jterm_ns for reference_ns, jterm_ns in
                zip(measurements[reference], measurements["jterm"])
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jterm", type=Path, required=True)
    reference_group = parser.add_mutually_exclusive_group(required=True)
    reference_group.add_argument("--ghostty", type=Path, help="native libghostty-vt adapter")
    reference_group.add_argument("--baseline", type=Path, help="baseline native_peer_ingest executable")
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--trials", type=int, default=10)
    parser.add_argument("--mib", type=int, default=16, help="approximate MiB of input per trial")
    parser.add_argument("--extended-history", action="store_true",
                        help="also compare plain, mixed-style, dense-style and Unicode scrollback")
    parser.add_argument("--dense-cjk", action="store_true",
                        help="also compare dense CJK redraw and scrollback")
    parser.add_argument("--archive-variability", action="store_true",
                        help="also compare fixed-shape CJK history with changing text fields or whole rows")
    parser.add_argument("--complex-unicode", action="store_true",
                        help="also compare non-CJK text, grapheme sequences and varied combining marks")
    parser.add_argument("--sustained-history", action="store_true",
                        help="also compare steady scrollback at the retained row limit (--baseline)")
    parser.add_argument("--without-history", action="store_true",
                        help="disable scrollback while preserving each workload's bytes")
    parser.add_argument("--workload", action="append", metavar="NAME",
                        help="measure only this workload (repeat for additional workloads)")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.trials < 1 or args.mib < 1 or args.cpu not in os.sched_getaffinity(0):
        parser.error("positive trials/MiB and a CPU in the current affinity mask are required")
    if args.sustained_history and args.baseline is None:
        parser.error("--sustained-history requires --baseline for exact retained row counts")
    if args.sustained_history and args.without_history:
        parser.error("--sustained-history exercises scrollback and requires history")
    streams = workloads(
        args.extended_history, args.dense_cjk, args.archive_variability,
        args.complex_unicode, args.sustained_history,
    )
    if args.workload:
        unknown = sorted(set(args.workload) - streams.keys())
        if unknown:
            parser.error(f"unknown workload(s): {', '.join(unknown)}")
        streams = {name: streams[name] for name in args.workload}
    os.sched_setaffinity(0, {args.cpu})

    reference = "baseline" if args.baseline is not None else "ghostty"
    binaries = {key: getattr(args, key).resolve() for key in ("jterm", reference)}
    governor = Path(f"/sys/devices/system/cpu/cpu{args.cpu}/cpufreq/scaling_governor")
    report = {
        "scope": "native VT ingestion with matched retained row counts",
        "status": "failed",
        "reference": reference,
        "binary_sha256": {key: digest(path.read_bytes()) for key, path in binaries.items()},
        "runner_sha256": digest(Path(__file__).read_bytes()),
        "cpu": args.cpu,
        "smt_siblings": smt_siblings(args.cpu),
        "cpu_model": next((line.split(":", 1)[1].strip() for line in Path("/proc/cpuinfo").read_text().splitlines()
                           if line.startswith("model name")), None),
        "governor": governor.read_text().strip() if governor.is_file() else None,
        "system": platform.platform(),
        "columns": 120, "rows": 40, "chunk_bytes": 4096,
        "trials": args.trials, "requested_mib": args.mib,
        "without_history": args.without_history,
        "jterm_underline_colors": os.environ.get("JTERM_BENCH_UNDERLINE_COLORS") == "1",
        "workloads": {},
    }
    if args.ghostty is not None:
        report["ghostty_version"] = subprocess.check_output(
            [binaries["ghostty"], "--version"], text=True
        ).strip()
    with args.output.open("x", encoding="utf-8") as output:
        try:
            compare(args, binaries, reference, report, streams)
            report["status"] = "passed"
        except Exception as error:
            report["error"] = str(error)
            raise
        finally:
            json.dump(report, output, indent=2)
            output.write("\n")


if __name__ == "__main__":
    main()
