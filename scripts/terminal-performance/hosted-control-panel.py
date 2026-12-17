#!/usr/bin/env python3
"""Compare hosted VT ingestion with repeatable, projection-gated controls."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import random
import runpy
import statistics
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ADAPTER = runpy.run_path(str(HERE / "styled-app-compare.py"))
PROJECTION = ADAPTER["PROJECTION"]
STYLES = tuple(ADAPTER["STYLE_FIELDS"])
WINDOW = 40
DEFAULT_SAVED = 360


def digest(data):
    return hashlib.sha256(data).hexdigest()


def scroll_inputs():
    """Vary field location, length, occupancy and hard/soft boundaries independently."""
    rng = random.Random(97443)
    alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz 0123456789/ -:_=   "

    def draw(size):
        return bytes(rng.choices(alphabet, k=size - 1)) + bytes([rng.randrange(65, 90)])

    def lines(rows):
        return b"\r\n".join(rows) + b"\r\n"

    sample = draw(70)
    yield "uniform", lines(sample for _ in range(512))
    for name, pos in (("first", 0), ("last", 65), ("mid", 19)):
        yield f"changing-{name}", lines(
            sample[:pos] + f"{index:05d}".encode() + sample[pos + 5:] for index in range(512)
        )
    yield "random-fixed", lines(draw(70) for _ in range(512))
    yield "random-var", lines(draw(rng.randint(25, 119)) for _ in range(512))
    yield "short-ascii", lines(draw(rng.randint(7, 19)) for _ in range(512))
    yield "blank-tail", lines(draw(64) + b" " * 6 for _ in range(512))
    yield "full-column", lines(draw(120) for _ in range(512))
    yield "wide-ascii", lines(draw(190) for _ in range(512))
    yield "midstream", lines(
        draw(rng.randint(40, 94)) if i % 9 < 7 else
        b"\x1b[38;2;17;205;29m" + ("快照 e\u0301 状态🙂" if i % 9 == 7 else "café MIXED").encode() + b"\x1b[m"
        for i in range(512)
    )
    yield "status-pair", lines(
        sample[:21] + f"{index:05d}".encode() + sample[26:50] + draw(32) for index in range(512)
    )
    rng = random.Random(435491)
    for name, size in (("wrap-plain", 120 * 2048), ("wrap-long", 120 * 200 + 3),
                       ("wrap-odd", 120 * 47 + 31), ("wrap-half", 120 * 5 + 39)):
        ending = b"" if name == "wrap-plain" else b"\r\n"
        payload = b"".join(bytes(rng.choices(alphabet, k=size)) + ending
                           for _ in range(max(1, 65536 // size)))
        yield name, payload
        if name == "wrap-plain":
            # Keep both sides of deferred wrapping in the report.
            yield "wrap-follow", payload + b"Q"


def accent_inputs():
    """Exercise short, shared and mixed combining sequences on old and new rows."""
    rng = random.Random(88433)

    def draw(count, marks):
        letters = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"
        return "".join(
            rng.choice(letters) +
            "".join(chr(rng.randrange(0x300, 0x370)) for _ in range(marks or rng.randint(1, 3)))
            for _ in range(count))

    for marks in (1, 2, 3, 0, 4):
        for mode in ("redraw", "history"):
            home = "\x1b[H" if mode == "redraw" else ""
            data = "".join(home + "\r\n".join(
                "  " + draw(rng.randint(4, 50), marks) + "\x1b[K" for _ in range(39))
                + "\r\n" for _ in range(6))
            yield f"accents-{marks}-{mode}", data.encode(), mode == "history"


def log_inputs():
    """Vary recurrence distance, styled prefixes and misses in a 512-line feed."""
    rng = random.Random(571119)
    values = [
        "状态 解析中 👨\u200d🔬: café e\u0301 ready now", "compiled: 34 units, elapsed 5.49 s",
        "café MIXED", "αβγ Καλημέρα κόσμε!", "error 👨🏿\u200d💻 source locations 终端",
        "warning: unmatched state.", "file not found", "🎯 OK",
    ]

    def noise():
        return "".join(rng.choices("ABCDEFGHIJKabcdefghijk- ._=  012345679", k=rng.randrange(12, 100)))

    for size in (1, 2, 4, 8):
        for stride in (1, 5):
            data = "".join((noise() if i % stride else
                            f"\x1b[38;2;22;42;88m{values[i // stride % size]}\x1b[m") + "\r\n"
                           for i in range(512))
            yield f"mixed-{stride}-{size}", data.encode()
    for name, reset in (("no-reset", ""), ("compact", "\x1b[m"), ("explicit", "\x1b[0m")):
        yield "prefix-" + name, "".join(
            f"{i:04} \x1b[1;36m{values[i % 2]}{reset}\r\n" for i in range(512)).encode()
    # Distinct text, changing rendition with equal initial bytes, and a
    # working set deliberately larger than the replay cache.
    yield "variable-lines", "".join(
        f"\x1b[38;2;22;42;88m{noise()} 模块{i:04}\x1b[m\r\n" for i in range(512)).encode()
    yield "variable-pen", "".join(
        f"\x1b[38;2;22;42;{i % 251}mcompiled, 无错误, ready for distribution\x1b[0m\r\n"
        for i in range(512)).encode()
    yield "rotating-sixteen", "".join(
        f"\x1b[1;36mBuild {i % 16:02}, {values[i % 8]}\x1b[m\r\n" for i in range(512)).encode()
    yield "variable-number", "".join(
        f"\x1b[38;2;22;42;88m{values[i % 8]} stage {i:05}\x1b[m\r\n" for i in range(512)).encode()


def cursor_inputs():
    """Sparse edits and repaints at 120 x 40. No history or query traffic."""
    rng = random.Random(36512)
    edits = [(rng.randint(1, 40), rng.randint(1, 115), rng.randint(0, 9999))
             for _ in range(2048)]
    yield "cursor-sparse", "".join(
        f"\x1b[{row};{col}H{value % 10}" for row, col, value in edits).encode()
    yield "cursor-relative", "".join(
        f"\x1b[{row};1H{value:04}\x1b[{col % 88 + 1}C*\x1b[1D+\x1b[5G."
        for row, col, value in edits).encode()
    yield "cursor-dashboard", "".join(
        f"\x1b[{row};1H\x1b[3{value % 7 + 1}m{row:02} worker\x1b[m"
        f"\x1b[18G任务 {value:04}  \x1b[42G{'#' * (value % 24)}\x1b[K"
        for row, _, value in edits).encode()
    yield "cursor-extended-han", "".join(
        f"\x1b[{row};1H" + "".join(chr(base + rng.randrange(256))
                                  for base in (0x3400, 0x4e00, 0x20000, 0x30000) * 12)
        for row, _, _ in edits[:256]).encode()


def edit_inputs():
    """Changing incremental application views within a 120 by 40 viewport."""
    rows = [(i, 1 + i % 38, (i * 7919) % 100000) for i in range(1024)]
    yield "edits-status", "".join(
        f"\x1b[{row};1Hworker {row:02}  job={value:05}  "
        f"cpu={i % 100:02}%\x1b[58Gqueue={i % 17:02}   \x1b[K"
        for i, row, value in rows).encode()
    yield "edits-colored-list", "".join(
        f"\x1b[{row};1H\x1b[3{i % 7 + 1}m{value:05} "
        f"{('running', 'waiting', 'done')[i % 3]:8}\x1b[m"
        f"\x1b[30Gsrc/module_{i % 83:02}.rs\x1b[K"
        for i, row, value in rows).encode()
    yield "edits-spaces", "".join(
        f"\x1b[{row};4H{value:05}    {i % 19:02}\x1b[5D  "
        f"\x1b[42G{'+' * (i % 31):31}\x1b[91G{i % 100:02}"
        for i, row, value in rows).encode()
    yield "edits-wide", "".join(
        f"\x1b[{row};1H任务 {value:05}  "
        + ("编译中" if i % 2 else "已完成")
        + f"\x1b[35G界面 e\u0301 {chr(0x4e00 + i % 128)}\x1b[K"
        for i, row, value in rows).encode()
    yield "edits-progress", "".join(
        f"\x1b[{row};1H[{('#' * (i % 51)).ljust(50)}] {i % 101:3}%"
        f"\x1b[75G{value:05}\x1b[2D..\x1b[K"
        for i, row, value in rows).encode()


def cases(suite):
    standard = runpy.run_path(str(HERE / "native-peer-ingest.py"))["workloads"](
        extended_history=True, dense_cjk=True, archive_variability=True,
        complex_unicode=True, sustained_history=True)
    if suite in ("standard", "all"):
        for name, (payload, _, depth) in standard.items():
            yield name, payload, bool(depth)
    if suite in ("scroll", "all"):
        for name, payload in scroll_inputs():
            yield name, payload, True
    if suite in ("accents", "all"):
        yield from accent_inputs()
    if suite in ("logs", "all"):
        for name, payload in log_inputs():
            yield name, payload, True
    if suite == "edits":
        for name, payload in edit_inputs():
            yield name, payload, False
    if suite == "cursor":
        for name, payload in cursor_inputs():
            yield name, payload, False
    if suite == "commands":
        inputs = dict(scroll_inputs())
        inputs["sustained-history-ascii"] = standard["sustained-history-ascii"][0]
        start = b"\x1b]133;A\x07$ \x1b]133;B\x07run\r\n\x1b]133;C;id=log;cmdline_url=run\x07"
        finish = b"\r\n\x1b]133;D;0;id=log\x07"
        for name in ("sustained-history-ascii", "wide-ascii", "short-ascii", "wrap-plain", "random-var"):
            data = inputs[name][:11940]
            if name != "wrap-plain":
                data = data[:data.rindex(b"\n") + 1]
            yield "active-" + name, start + data + finish, True


def suffix(state, extra, saved, styled=True):
    offset = state["history_rows"] - saved
    if offset < 0:
        raise ValueError(f"required {saved} saved rows, observed {state['history_rows']}")
    fields = {"cursor": state["cursor"], "rows": state["rows"], "columns": state["columns"],
              "history_rows": saved, "row_text": state["row_text"][offset:]}
    for key in ("nonblank_column_heads",) + (STYLES if styled else ()):
        entries = state[key] if key in state else extra.get(key, [])
        fields[key] = [[row - offset, *values] for row, *values in entries if row >= offset]
    return fields


def fingerprints(fields):
    return {k: digest(json.dumps(v, ensure_ascii=False, separators=(",", ":")).encode())
            for k, v in fields.items()}


def compare(candidate, other):
    # The GTK adapter exposes no per-cell styles. Compare directly with
    # jterm, independently of the Ghostty gate and actual retained depth.
    errors = {}
    for key, right in other.items():
        left = candidate[key]
        if left != right:
            if isinstance(right, list):
                index = next((i for i, pair in enumerate(zip(left, right)) if pair[0] != pair[1]),
                             min(len(left), len(right)))
                left = left[index] if index < len(left) else None
                right = right[index] if index < len(right) else None
                errors[key] = dict(index=index, candidate=left, peer=right)
            else:
                errors[key] = dict(candidate=left, peer=right)
    return errors


def read_result(output):
    header, body = output.split(b"\n", 1)
    fields = header.split(maxsplit=3)
    if len(fields) != 4 or fields[0] != b"M":
        raise ValueError("invalid adapter header")
    wall, cpu = (int(value) for value in fields[1:3])
    if wall <= 0 or cpu <= 0:
        raise ValueError("missing wall or process CPU sample")
    return dict(wall_ns=wall, cpu_ns=cpu, state_sha256=digest(fields[3] + b"\n" + body))


def measure(name, data, saved, binaries, args, path):
    repeats = math.ceil(args.mib * 2**20 / len(data))
    total = repeats * len(data)
    path.write_bytes(data)
    metadata = {}
    projections = {}
    order = list(binaries)
    requested = saved
    calibration = None

    def run(engine, budget):
        options = []
        if engine == "ghostty":
            options = ["--grapheme-mode=on"]
        elif engine != "libvte":
            if args.tracked:
                options = ["--transcript" if args.transcript else "--tracked"]
            if args.columns != 120:
                options.append(f"--columns={args.columns}")
            if args.rows != WINDOW:
                options.append(f"--rows={args.rows}")
        return subprocess.check_output([binaries[engine], path, str(repeats), str(budget), *options],
                                       stderr=subprocess.PIPE, timeout=180)

    presets = [550, 720, 1024]
    if args.match_history and requested:
        # Ghostty's argument selects a byte budget. Measure the resulting
        # depth outside the timed sample set before starting any adapter.
        for budget in presets:
            output = run("ghostty", budget)
            meta, _, _ = PROJECTION["parse"](output.decode(), columns=args.columns, height=args.rows)
            if meta["history_rows"] >= requested:
                break
        saved = meta["history_rows"]
        maximum = 1024 - (args.rows if "libvte" in binaries else 0)
        if not requested <= saved <= maximum:
            raise ValueError(f"{name}: cannot match observed depth {saved} with requested minimum {requested}")
        calibration = dict(argument=budget, observed=saved, state_sha256=read_result(output)["state_sha256"])

    for engine in order:
        # Ghostty uses a byte budget. Select the first preset that actually
        # retains the requested suffix, without consulting its timing.
        budgets = [saved]
        if engine == "ghostty" and requested:
            budgets = [calibration["argument"]] if calibration else presets
        if engine == "libvte" and saved:
            budgets = [saved + args.rows]
        for budget in budgets:
            try:
                output = run(engine, budget)
            except subprocess.CalledProcessError as error:
                # Some versions of the GTK adapter cannot certify a pending
                # right-margin cursor. Keep the rejection and take no samples.
                reason = error.stderr.decode(errors="replace").strip()
                if engine != "libvte" or not reason.endswith("cursor API and independent report disagree"):
                    raise RuntimeError(f"{name}, {engine}: {reason}") from error
                metadata[engine] = dict(argument=budget, comparable=False, samples=[],
                                        adapter_error=reason, exit_code=error.returncode)
                break
            meta, state, extra = PROJECTION["parse"](output.decode(), columns=args.columns, height=args.rows)
            if state["history_rows"] >= saved:
                break
        if engine in metadata:
            continue
        if engine == "ghostty" and (extra.get("grapheme_mode") != 1 or extra.get("screen") != 0):
            raise ValueError("Ghostty did not use the primary screen with grapheme clustering")
        if engine == "ghostty" and calibration and read_result(output)["state_sha256"] != calibration["state_sha256"]:
            raise ValueError(f"{name}: Ghostty changed after calibration")
        if engine in ("baseline", "candidate") and state["history_rows"] != saved:
            raise ValueError(f"{name}: unexpected jterm history depth")
        if engine in ("baseline", "candidate") and args.transcript and not extra.get("transcript"):
            raise ValueError(f"{name}: transcript anchors missing")
        if extra.get("unsupported_count", 0):
            raise ValueError(f"{name}: unsupported {engine} event")
        observed = state["history_rows"]
        selected = min(saved, observed)
        projection = suffix(state, extra, selected, engine != "libvte")
        projections[engine] = projection
        metadata[engine] = dict(
            argument=budget, observed=observed, selected=selected, cursor=meta["cursor"],
            pending_wrap=extra.get("pending_wrap"), state_sha256=read_result(output)["state_sha256"],
            field_hashes=fingerprints(projection), samples=[])
        if "transcript" in extra:
            metadata[engine]["transcript"] = dict(
                rows=len(extra["transcript"]), first=extra["transcript"][0], last=extra["transcript"][-1],
                sha256=fingerprints({"anchors": extra["transcript"]})["anchors"])
    if metadata["candidate"]["state_sha256"] != metadata["baseline"]["state_sha256"]:
        raise ValueError(f"{name}: baseline and candidate projections differ")
    order = list(projections)
    for engine in order:
        info = metadata[engine]
        info["differences"] = compare(projections["candidate"], projections[engine])
        if args.match_history and info["observed"] != saved:
            info["differences"]["actual_depth"] = dict(candidate=saved, peer=info["observed"])
        info["comparable"] = not info["differences"] and info["selected"] == saved

    schedule = []
    for trial in range(args.trials):
        start = trial % len(order)
        turn = order[start:] + order[:start]
        if trial // len(order) % 2:
            turn.reverse()
        schedule.append(turn)
        for engine in turn:
            info = metadata[engine]
            sample = read_result(run(engine, info["argument"]))
            if sample.pop("state_sha256") != info["state_sha256"]:
                raise ValueError(f"{name}: {engine} state changed in trial {trial + 1}")
            info["samples"].append(sample)

    for info in metadata.values():
        if "adapter_error" in info:
            continue
        for clock in ("wall", "cpu"):
            samples = [s[clock + "_ns"] for s in info["samples"]]
            median = statistics.median(samples)
            info[clock + "_mib_per_second"] = total * 1e9 / (2**20 * median)
            info[clock + "_mad_fraction"] = statistics.median(abs(t - median) for t in samples) / median
    candidate = metadata["candidate"]["cpu_mib_per_second"]
    ratios = {key: candidate / info["cpu_mib_per_second"] for key, info in metadata.items()
              if key != "candidate" and info["comparable"]}
    return dict(name=name, bytes=len(data), sha256=digest(data), repeats=repeats, fed=total,
                requested_saved=requested, saved=saved, calibration=calibration,
                schedule=schedule, engines=metadata, candidate_cpu_ratios=ratios)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "ghostty", "libvte"):
        parser.add_argument("--" + name, type=Path, required=name in ("baseline", "candidate"))
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--trials", type=int, default=8)
    parser.add_argument("--mib", type=int, default=8)
    parser.add_argument("--saved-rows", type=int, default=DEFAULT_SAVED)
    parser.add_argument("--match-history", action="store_true",
                        help="calibrate the final saved depth with Ghostty and require equal observed counts")
    parser.add_argument("--suite", choices=["standard", "scroll", "accents", "logs", "all", "commands", "cursor", "edits"],
                        default="all")
    parser.add_argument("--case", action="append", help="run only named cases, repeatable")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--tracked", action="store_true", help="enable hosted features in both jterm binaries")
    mode.add_argument("--transcript", action="store_true", help="also track and check transcript row identities")
    parser.add_argument("--columns", type=int, default=120, help="peer builds must use the same PANEL_COLS")
    parser.add_argument("--rows", type=int, default=WINDOW, help="peer builds must use the same PANEL_ROWS")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    args.tracked |= args.transcript
    if not 1 <= args.columns <= 400 or not 1 <= args.rows <= 128:
        parser.error("use 1..400 columns and 1..128 rows")
    if args.cpu not in os.sched_getaffinity(0) or args.mib <= 0 or args.trials <= 0:
        parser.error("available CPU and positive trials/MiB required")
    if not 0 <= args.saved_rows <= DEFAULT_SAVED:
        parser.error("saved rows must be between 0 and 360")
    if args.match_history and not args.ghostty:
        parser.error("--match-history requires --ghostty")
    if args.suite == "commands" and not args.tracked:
        parser.error("command observation requires --tracked")
    inputs = list(cases(args.suite))
    if args.case:
        unknown = set(args.case) - {name for name, _, _ in inputs}
        if unknown:
            parser.error(f"unknown cases {sorted(unknown)}")
        inputs = [case for case in inputs if case[0] in args.case]
    binaries = {key: getattr(args, key).resolve() for key in ("baseline", "candidate", "ghostty", "libvte")
                if getattr(args, key)}
    os.sched_setaffinity(0, {args.cpu})
    report = dict(
        schema="hosted-control-panel/v1", complete=False, suite=args.suite, tracked=args.tracked,
        transcript=args.transcript, columns=args.columns, rows=args.rows, match_history=args.match_history,
        cpu=args.cpu, platform=platform.platform(), python=platform.python_version(),
        trials=args.trials, mib=args.mib, saved_rows=args.saved_rows,
        scope=f"{args.columns}x{args.rows}, 4096-byte feeds. Median process CPU and wall time per adapter. "
              "All samples follow one discarded projection run. Public text trims trailing ASCII spaces. "
              "Check nonblank column heads and cursor, plus style fields for Ghostty. "
              "Rendered pixels, wrap origin, native attributes and hidden cluster boundaries are outside the gate.",
        binaries={key: digest(binary.read_bytes()) for key, binary in binaries.items()},
        scripts={path.name: digest(path.read_bytes()) for path in (
            Path(__file__), HERE / "native-peer-ingest.py", HERE / "libvte-unicode-compare.py",
            HERE / "styled-app-compare.py", HERE / "styled-app-native.rs")}, cases=[])

    def save():
        scratch = args.output.with_suffix(args.output.suffix + ".partial")
        scratch.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        scratch.replace(args.output)

    with tempfile.TemporaryDirectory() as tmp:
        save()
        for name, data, history in inputs:
            case = measure(name, data, args.saved_rows if history else 0, binaries,
                           args, Path(tmp) / "control.bin")
            report["cases"].append(case)
            rates = [f"{k}={v['cpu_mib_per_second']:.1f}" if v["comparable"] else f"{k}=excluded"
                     for k, v in case["engines"].items()]
            print(name, *rates, flush=True)
            save()
    report["complete"] = True
    save()


if __name__ == "__main__":
    main()
