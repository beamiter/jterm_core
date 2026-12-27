#!/usr/bin/env python3
r"""Run five native raw-PTY tests behind one synchronization point per case.

Use --runner APP=SCRIPT to supply a frontend's graphical runtime, if necessary.
The script must exec its arguments unchanged and share the output directory.
All applications run in separate Xvfb sessions. Choose a new output path and
five unused X display numbers. See native-pty-burst-smoke.py for dependencies.

Add --stream-lines 65536 --rounds 3 to synchronize primary-screen output
instead. Each round measures the actual writer overlap and verifies keyboard
dispatch during the shared interval. Add --require-live-input to require
one key per display to reach its PTY inside the same interval. Aether uses
jsh from PATH in this mode.

python3 scripts/native-pty-parallel-smoke.py --output /tmp/new-pty-stress \
  anvil=/path/anvil forge=/path/forge ember=/path/ember frost=/path/frost \
  aether=/path/tauri-terminal-lab
"""
import argparse
from functools import partial
import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

APPS = ("anvil", "forge", "ember", "frost", "aether")
CASES = ("type-128", "navigation", "repeat-taps", "type-513", "hold")
READY_TIMEOUT = 100
LEAD_NS = 250_000_000
# Declared before the run, not adjusted to observed scheduling jitter.
MAX_START_LAG_NS = 150_000_000
MIN_HOLD_OVERLAP_NS = 100_000_000
MIN_HOLD_NS = 650_000_000
clock = time.monotonic_ns


def wait_for_all(directory, index, app):
    """All participants rendezvous after PTY calibration and between trials."""
    ready = clock()
    gate = directory / f"gate-{index}-{app}"
    tmp = gate.with_suffix(".tmp")
    tmp.write_text(str(ready))
    tmp.replace(gate)
    files = [directory / f"gate-{index}-{name}" for name in APPS]
    while not all(path.exists() for path in files):
        if (directory / "abort").exists() or clock() - ready > READY_TIMEOUT * 1_000_000_000:
            raise RuntimeError(f"Barrier {index} incomplete")
        time.sleep(.01)
    target = max(int(path.read_text()) for path in files) + LEAD_NS
    while (remaining := target - clock()) > 0:
        time.sleep(remaining / 1e9)
    return ready, target


def worker(app, binary, script, root, stream_lines=0, rounds=1):
    spec = importlib.util.spec_from_file_location("native_raw", script)
    raw = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(raw)
    trial = raw.trial

    class SynchronizedKeys(raw.NativeKeys):
        case_index = 0

        def inject(self, keys, hold):
            if keys == ["q"]:
                return super().inject(keys, hold)
            # raw.run has already verified the visible color marker, X11 q
            # delivery and exact q at the reader before invoking a trial.
            ready, target = wait_for_all(root, self.case_index, app)
            self.case_index += 1
            stamps, codes, observed = super().inject(keys, hold)
            self.sync = dict(ready_ns=ready, target_ns=target, first_ns=stamps[0],
                             last_ns=stamps[-1], injected_ns=clock(), display=os.environ["DISPLAY"],
                             hold_dispatch=self.hold_dispatch)
            return stamps, codes, observed

    def record(board, *args, **kwargs):
        row, offset = trial(board, *args, **kwargs)
        row.update(board.sync)
        return row, offset

    def stream_gate(number):
        ready, target = wait_for_all(root, number, app)
        return dict(ready_ns=ready, target_ns=target, display=os.environ["DISPLAY"])

    os.environ["JTERM_PRIVATE_PTY_TEST"] = "1"
    sys.argv = [str(script), "--rounds", str(rounds), "--output", str(root / app), f"{app}={binary}"]
    if stream_lines:
        raw.stream_trial = partial(raw.stream_trial, gate=stream_gate)
        sys.argv.extend(["--stream-lines", str(stream_lines), "--timeout", "90"])
    else:
        raw.NativeKeys = SynchronizedKeys
        raw.trial = record
    # Unwind the raw test's native_app context before the display is stopped.
    # This also releases the child PTY host, which has its own process group.
    def cancelled(signum, frame):
        if (root / "abort").exists():
            signal.setitimer(signal.ITIMER_REAL, 0)
            raise SystemExit(1)

    signal.signal(signal.SIGALRM, cancelled)
    signal.setitimer(signal.ITIMER_REAL, 1, 1)
    try:
        return raw.main()
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)


def assess_timing(group, name):
    """Common-start dispatch evidence; not server or physical key timing."""
    if (len(group) != len(APPS) or {r["app"] for r in group} != set(APPS)
            or len({r["display"] for r in group}) != len(APPS)
            or len({r["target_ns"] for r in group}) != 1):
        raise RuntimeError(f"Invalid five-display start for {name}")
    target = group[0]["target_ns"]
    if (max(r["ready_ns"] for r in group) + LEAD_NS != target
            or any(not (0 <= r["ready_ns"] <= target <= r["first_ns"]
                        <= r["last_ns"] <= r["injected_ns"]) for r in group)):
        raise RuntimeError(f"Invalid five-display start for {name}")
    first = [r["first_ns"] for r in group]
    report = dict(case=name, scope="common-start dispatch (not physical input)",
                  first_key_spread_ns=max(first) - min(first),
                  maximum_start_lag_ns=max(first) - target,
                  max_allowed_start_lag_ns=MAX_START_LAG_NS)
    common = report["maximum_start_lag_ns"] <= MAX_START_LAG_NS
    report["common_start_proven"] = common
    if name == "hold":
        holds = [r.get("hold_dispatch") for r in group]
        if any(h is None for h in holds):
            report.update(hold_overlap_proven=False, timing_proven=False,
                          reason="Missing explicit hold dispatch boundaries")
            return report
        for r, h in zip(group, holds):
            if not (r["first_ns"] == r["last_ns"] <= h["down_flushed_ns"]
                    <= h["up_started_ns"] <= h["up_flushed_ns"] <= r["injected_ns"]):
                raise RuntimeError(f"Invalid hold dispatch interval for {r['app']}")
        overlap = min(h["up_started_ns"] for h in holds) - max(h["down_flushed_ns"] for h in holds)
        shortest = min(h["up_started_ns"] - h["down_flushed_ns"] for h in holds)
        held = overlap >= MIN_HOLD_OVERLAP_NS and shortest >= MIN_HOLD_NS
        report.update(scope="overlap of client hold dispatch intervals (not server or physical input)",
                      hold_overlap_ns=overlap, min_required_overlap_ns=MIN_HOLD_OVERLAP_NS,
                      shortest_hold_ns=shortest, min_required_hold_ns=MIN_HOLD_NS,
                      hold_overlap_proven=held, timing_proven=common and held)
    else:
        report["timing_proven"] = common
    return report


def assess_stream(group, *, require_live_input=False):
    """Require five overlapping PTY writes and a real dispatch per display during overlap."""
    if (len(group) != len(APPS) or {r["app"] for r in group} != set(APPS)
            or len({r["display"] for r in group}) != len(APPS)
            or any(len({r[key] for r in group}) != 1 for key in ("round", "stream_lines", "target_ns"))):
        raise RuntimeError("Inconsistent stream participants, settings or clocks")
    target = group[0]["target_ns"]
    if max(r["ready_ns"] for r in group) + LEAD_NS != target:
        raise RuntimeError("Unexpected writer start target")
    report = dict(case="stream", round=group[0]["round"], stream_lines=group[0]["stream_lines"],
                  scope="local writes, X11 dispatch and PTY reads on five isolated displays",
                  require_live_input=require_live_input,
                  max_allowed_start_lag_ns=MAX_START_LAG_NS, timing_proven=False)
    if any(r.get(key) is None for r in group for key in ("write_started_ns", "write_finished_ns", "visible_ns")):
        return dict(report, reason="Missing final frame or writer interval")
    for row in group:
        if not (0 <= row["ready_ns"] <= target <= row["write_started_ns"]
                <= row["write_finished_ns"] <= row["visible_ns"]):
            raise RuntimeError(f"Invalid stream timestamps for {row['app']}")
        sent, received = row["sent_ns"], row["received_ns"]
        probes = bytes.fromhex(row["expected_hex"])
        if (len(sent) < 2 or sent != sorted(sent)
                or len(sent) != len(probes) or probes[-1:] != b"z"
                or probes[:-1] != bytes(ord("a") + i % 15 for i in range(len(probes) - 1))
                or not (row["write_started_ns"] <= sent[0] <= sent[-2] <= row["visible_ns"] <= sent[-1])):
            raise RuntimeError(f"Invalid stream key dispatch for {row['app']}")
        if row["ok"] and (len(received) != len(sent) or received != sorted(received)
                          or any(a > b for a, b in zip(sent, received))):
            raise RuntimeError(f"Invalid stream arrivals for {row['app']}")
    starts = [r["write_started_ns"] for r in group]
    left = max(starts)
    right = min(r["write_finished_ns"] for r in group)
    # The final post-paint 'z' only confirms responsiveness after the burst.
    sent = {r["app"]: sum(left <= t < right for t in r["sent_ns"][:-1]) for r in group}
    received = {r["app"]: sum(left <= t < right for t in r["received_ns"][:-1]) for r in group}
    # Arrival of an earlier dispatch and dispatch of a later key do not
    # prove that a single key traversed the whole path during the overlap.
    delivered = {r["app"]: sum(left <= start <= end < right
                               for start, end in zip(r["sent_ns"][:-1], r["received_ns"][:-1]))
                 if r["ok"] else 0 for r in group}
    common = left - target <= MAX_START_LAG_NS
    report.update(write_start_spread_ns=left - min(starts), maximum_start_lag_ns=left - target,
                  write_overlap_ns=max(0, right - left), common_start_proven=common,
                  dispatches_during_overlap=sent, arrivals_during_overlap=received,
                  all_readers_received_during_overlap=all(received.values()),
                  deliveries_during_overlap=delivered,
                  timing_proven=(common and right > left and all(sent.values())
                                 and (not require_live_input or all(delivered.values()))))
    return report


def collect(root, stream_lines=0, rounds=1, *, require_live_input=False):
    summary, rows = {}, []
    for app in APPS:
        data = root / app
        info = json.loads((data / "summary.json").read_text())[app]
        work = data / app
        trials = [json.loads(line) for line in (work / "trials.jsonl").read_text().splitlines()]
        chunks = [json.loads(line) for line in (work / "rx.jsonl").read_text().splitlines()]
        raw = b"".join(bytes.fromhex(data) for _, data in chunks)
        if raw != b"q" + b"".join(bytes.fromhex(r["actual_hex"]) for r in trials):
            raise RuntimeError(f"Unaccounted input bytes for {app}")
        cases = ("stream",) * rounds if stream_lines else CASES
        if (tuple(r["case"] for r in trials) != cases or info["total"] != len(cases)
                or info["passed"] != sum(r["ok"] for r in trials)):
            raise RuntimeError(f"Incomplete trial set for {app}")
        if stream_lines:
            if (info["stream_lines"] != stream_lines or info["mode"] != "block"
                    or any(row["round"] != index or row["stream_lines"] != stream_lines
                           for index, row in enumerate(trials, 1))):
                raise RuntimeError(f"Unexpected stream round or line count for {app}")
            if any(row["ok"] and row["actual_hex"] != row["expected_hex"] for row in trials):
                raise RuntimeError(f"Stream input bytes disagree for {app}")
            # Check every reported byte against the independent raw TTY log.
            # Skip only the calibrated 'q' before the first round.
            observed = [when for when, data in chunks for _ in bytes.fromhex(data)][1:]
            if observed != [when for row in trials for when in row["received_ns"]]:
                raise RuntimeError(f"Unaccounted stream input times for {app}")
            if any(previous.get("visible_ns") is not None
                   and previous["visible_ns"] > current["ready_ns"]
                   for previous, current in zip(trials, trials[1:])):
                raise RuntimeError(f"Overlapping stream rounds for {app}")
        info["status"] = "pass" if all(r["ok"] for r in trials) else "fail"
        summary[app] = info
        rows.extend(dict(app=app, **r) for r in trials)
    timing = []
    if stream_lines:
        for index in range(1, rounds + 1):
            receipt = assess_stream([row for row in rows if row["round"] == index],
                                    require_live_input=require_live_input)
            timing.append(receipt)
            overlap = receipt.get("write_overlap_ns", 0) / 1e6
            print(f'stream {index}: {overlap:.3f} ms of shared writes, '
                  f'timing {"proven" if receipt["timing_proven"] else "inconclusive"}')
    else:
        for name in dict.fromkeys(r["case"] for r in rows):
            group = [r for r in rows if r["case"] == name]
            receipt = assess_timing(group, name)
            timing.append(receipt)
            print(f'{name}: first-key spread {receipt["first_key_spread_ns"]/1e6:.3f} ms; '
                  f'timing {"proven" if receipt["timing_proven"] else "inconclusive"}')
    (root / "pty-parallel-timing.json").write_text(json.dumps(timing, indent=2) + "\n")
    (root / "pty-parallel.json").write_text(json.dumps(summary, indent=2) + "\n")
    (root / "pty-parallel.jsonl").write_text("".join(
        json.dumps(r, separators=(",", ":")) + "\n" for r in rows))
    # Keep byte integrity and timing evidence separately inspectable, even
    # when a late participant prevents the parallel claim.
    return all(r["ok"] for r in rows) and all(r["timing_proven"] for r in timing)


def entries(values):
    result = {}
    for value in values:
        name, eq, path = value.partition("=")
        if (name not in APPS or not eq or name in result
                or not Path(path).is_file() or not os.access(path, os.X_OK)):
            raise ValueError(f"Invalid executable {value!r}")
        result[name] = Path(path).resolve()
    return result


def stop_workers(root, children):
    if not any(child.poll() is None for child in children.values()):
        return
    (root / "abort").touch()
    for sig, grace in ((None, 10), (signal.SIGTERM, 3), (signal.SIGKILL, 3)):
        deadline = time.monotonic() + grace
        for child in children.values():
            if child.poll() is None and sig is not None:
                try:
                    os.killpg(child.pid, sig)
                except ProcessLookupError:
                    pass
        for child in children.values():
            try:
                child.wait(timeout=max(0, deadline - time.monotonic()))
            except subprocess.TimeoutExpired:
                if sig == signal.SIGKILL:
                    raise
        if all(child.poll() is not None for child in children.values()):
            return


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--script", type=Path, default=Path(__file__).with_name("native-pty-burst-smoke.py"),
                        help="raw PTY test script (default: sibling native-pty-burst-smoke.py)")
    parser.add_argument("--stream-lines", type=int, metavar="N",
                        help="synchronize N lines of colored output instead of the keyboard cases")
    parser.add_argument("--rounds", type=int, default=1, help="synchronized stream rounds in each live PTY")
    parser.add_argument("--require-live-input", action="store_true",
                        help="require one complete key delivery per PTY during the shared write interval")
    parser.add_argument("--display-start", type=int, default=203)
    parser.add_argument("--runner", action="append", default=[], metavar="NAME=SCRIPT")
    parser.add_argument("binaries", nargs=5, metavar="NAME=PATH")
    args = parser.parse_args()
    try:
        bins, runners = entries(args.binaries), entries(args.runner)
    except ValueError as error:
        parser.error(str(error))
    if args.display_start <= 0 or not args.script.is_file():
        parser.error("provide a positive private display number and the test script path")
    if args.rounds < 1 or (args.stream_lines is not None and args.stream_lines < 1):
        parser.error("provide positive rounds and stream lines")
    if (args.rounds != 1 or args.require_live_input) and not args.stream_lines:
        parser.error("--rounds and --require-live-input need --stream-lines")
    os.umask(0o077)
    root = args.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    env = os.environ.copy()
    for key in ("WAYLAND_DISPLAY", "SWAYSOCK", "DISPLAY", "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS"):
        env.pop(key, None)
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    children = {}
    try:
        for index, name in enumerate(APPS):
            cmd = ["xvfb-run", "-n", str(args.display_start + index), "-s",
                   "-screen 0 1700x1100x24 -nolisten tcp", "dbus-run-session", "--",
                   sys.executable, str(Path(__file__).resolve()), "--worker", name,
                   str(bins[name]), str(args.script.resolve()), str(root),
                   str(args.stream_lines or 0), str(args.rounds)]
            if name in runners:
                cmd.insert(0, str(runners[name]))
            with (root / f"{name}.log").open("w") as log:
                children[name] = subprocess.Popen(cmd, stdout=log, stderr=log, env=env,
                                                  start_new_session=True)
        deadline = time.monotonic() + 240 * args.rounds
        while any(child.poll() is None for child in children.values()):
            for app, child in children.items():
                if child.poll() and not (root / app / "summary.json").is_file():
                    (root / "abort").touch()
            if time.monotonic() >= deadline:
                raise TimeoutError("Check the individual frontend logs for a stalled test")
            time.sleep(.1)
        if (root / "abort").exists() or not all((root / app / "summary.json").is_file() for app in APPS):
            raise RuntimeError("Calibration or barrier failed. See the individual frontend logs.")
        passed = collect(root, args.stream_lines, args.rounds, require_live_input=args.require_live_input)
        return int(not passed or any(child.returncode for child in children.values()))
    finally:
        stop_workers(root, children)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--worker"]:
        sys.exit(worker(sys.argv[2], sys.argv[3], Path(sys.argv[4]), Path(sys.argv[5]),
                        *map(int, sys.argv[6:])))
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(130)
