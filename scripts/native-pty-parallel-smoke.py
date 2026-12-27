#!/usr/bin/env python3
r"""Run five native raw-PTY tests behind one synchronization point per case.

Use --runner APP=SCRIPT to supply a frontend's graphical runtime, if necessary.
The script must exec its arguments unchanged and share the output directory.
By default each application runs in a separate Xvfb session. Choose a new
output path and five unused X display numbers. Tests can also use
--backend wayland --pointer-client /path/to/native-pointer to start five
private Sway compositors. See native-pty-burst-smoke.py for dependencies.

Add --stream-lines 65536 --rounds 3 to synchronize primary-screen output
instead. Each round measures the actual writer overlap and verifies keyboard
dispatch during the shared interval. Add --require-live-input to require
one key per display to reach its PTY inside the same interval. Aether uses
jsh from PATH in this mode. To vary the load without restarting any client,
try --stream-lines 65536,131072,65536 --workload mixed --cadence-ms 25.

python3 scripts/native-pty-parallel-smoke.py --output /tmp/new-pty-stress \
  anvil=/path/anvil forge=/path/forge ember=/path/ember frost=/path/frost \
  aether=/path/tauri-terminal-lab
"""
import argparse
from functools import cache, partial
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


def load_raw(script):
    spec = importlib.util.spec_from_file_location("native_raw", script)
    raw = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(raw)
    return raw


def stream_options(lines, workload, cadence_ms):
    """Keep the original invocation for runners using the fixed-size interface."""
    counts = ",".join(map(str, lines)) if isinstance(lines, list) else str(lines)
    options = ["--stream-lines", counts, "--timeout", "90"]
    if workload:
        options.extend(["--workload", workload])
    if cadence_ms is not None:
        options.extend(["--cadence-ms", str(cadence_ms)])
    return options


def worker(app, binary, script, root, stream_lines=0, rounds=1, workload=None, cadence_ms=None,
           pointer_client=None):
    raw = load_raw(script)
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

    def record(board, path, name, *args, **kwargs):
        # Wayland holds are single physical presses followed by client
        # repeats and a separate release probe. Rendezvous once per case.
        if pointer_client:
            ready, target = wait_for_all(root, CASES.index(name), app)
        row, offset = trial(board, path, name, *args, **kwargs)
        if pointer_client:
            row.update(ready_ns=ready, target_ns=target, display=os.environ["WAYLAND_DISPLAY"])
        else:
            row.update(board.sync)
        return row, offset

    def stream_gate(number):
        ready, target = wait_for_all(root, number, app)
        display = os.environ["WAYLAND_DISPLAY" if pointer_client else "DISPLAY"]
        return dict(ready_ns=ready, target_ns=target, display=display)

    sys.argv = [str(script), "--rounds", str(rounds), "--output", str(root / app), f"{app}={binary}"]
    if pointer_client:
        sys.argv.extend(["--backend", "wayland", "--pointer-client", pointer_client])
    else:
        os.environ["JTERM_PRIVATE_PTY_TEST"] = "1"
    if stream_lines:
        raw.stream_trial = partial(raw.stream_trial, gate=stream_gate)
        sys.argv.extend(stream_options(stream_lines, workload, cadence_ms))
    else:
        if not pointer_client:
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


def latency_ms(delays_ns):
    """Nearest-rank quantiles across keys, not across per-round percentiles."""
    samples = sorted(delays_ns)

    def percentile(pct):
        return round(samples[(len(samples) * pct - 1) // 100] / 1e6, 3) if samples else None

    return dict(count=len(samples), p50=percentile(50), p95=percentile(95),
                p99=percentile(99), max=percentile(100))


def assess_stream(group, *, require_live_input=False, samples=None):
    """Require five overlapping PTY writes and a real dispatch per display during overlap."""
    if (len(group) != len(APPS) or {r["app"] for r in group} != set(APPS)
            or len({r["display"] for r in group}) != len(APPS)
            or any(len({r[key] for r in group}) != 1 for key in ("round", "stream_lines", "target_ns"))):
        raise RuntimeError("Inconsistent stream participants, settings or clocks")
    target = group[0]["target_ns"]
    settings = {(r.get("workload", "rgb"), r.get("cadence_ms", 150)) for r in group}
    if len(settings) != 1:
        raise RuntimeError("Inconsistent stream workload or cadence")
    workload, cadence_ms = settings.pop()
    if max(r["ready_ns"] for r in group) + LEAD_NS != target:
        raise RuntimeError("Unexpected writer start target")
    backends = {row.get("backend", "x11") for row in group}
    if len(backends) != 1 or not backends.issubset({"x11", "wayland"}):
        raise RuntimeError("Inconsistent stream backends")
    backend = backends.pop()
    seat = "Wayland" if backend == "wayland" else "X11"
    report = dict(case="stream", round=group[0]["round"], stream_lines=group[0]["stream_lines"],
                  workload=workload, cadence_ms=cadence_ms,
                  backend=backend,
                  scope=f"local writes, {seat} dispatch and PTY reads on five isolated displays",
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
    # Measure all dispatches inside the common writer interval. Restricting
    # this distribution to in-window arrivals would hide the slowest keys.
    latency = {}
    for row in group:
        delays = [end - start for start, end in zip(row["sent_ns"][:-1], row["received_ns"][:-1])
                  if left <= start < right] if row["ok"] else []
        latency[row["app"]] = latency_ms(delays)
        if samples is not None:
            samples[row["app"]].extend(delays)
    common = left - target <= MAX_START_LAG_NS
    report.update(write_start_spread_ns=left - min(starts), maximum_start_lag_ns=left - target,
                  write_overlap_ns=max(0, right - left), common_start_proven=common,
                  dispatches_during_overlap=sent, arrivals_during_overlap=received,
                  all_readers_received_during_overlap=all(received.values()),
                  deliveries_during_overlap=delivered, shared_write_key_ms=latency,
                  timing_proven=(common and right > left and all(sent.values())
                                 and (not require_live_input or all(delivered.values()))))
    return report


def check_stream_settings(info, trials, work, lines, rounds, workload, cadence_ms):
    counts = lines if isinstance(lines, list) else [lines] * rounds
    if (len(counts) != rounds or info["stream_lines"] != lines or info["mode"] != "block"
            or any(row["round"] != index or row["stream_lines"] != counts[index - 1]
                   for index, row in enumerate(trials, 1))):
        raise RuntimeError(f"Unexpected stream round or line count for {work.name}")
    expected = (workload or "rgb", cadence_ms or 150)
    # Old fixed-size receipts have no workload or cadence fields. A request
    # for explicit settings, including a changing load, needs the new proof.
    explicit = workload is not None or cadence_ms is not None or isinstance(lines, list)
    for data in [info, *trials]:
        if not explicit and "workload" not in data and "cadence_ms" not in data:
            continue
        if data.get("write_finished_ns") is None and data is not info and not data["ok"]:
            continue
        if (data.get("workload"), data.get("cadence_ms")) != expected:
            raise RuntimeError(f"Unexpected stream workload or cadence for {work.name}")
    for row in trials:
        if "workload" not in row:
            continue
        # Compare with the fixture's independent writer log, in addition to
        # the separate PTY reader transcript checked below.
        path = work / f"stream-{row['round']}.json"
        writer = json.loads(path.read_text())
        fields = ("workload", "phase_started_ns", "write_started_ns", "write_finished_ns", "output_bytes")
        if any(key not in writer or writer[key] != row.get(key) for key in fields):
            raise RuntimeError(f"Stream writer record disagrees for {work.name}")
        phases = writer["phase_started_ns"]
        count = min(4, row["stream_lines"]) if writer["workload"] == "mixed" else 1
        if (len(phases) != count or phases != sorted(phases)
                or not writer["write_started_ns"] <= phases[0] <= phases[-1] <= writer["write_finished_ns"]):
            raise RuntimeError(f"Invalid stream phases for {work.name}")


@cache
def wayland_cases():
    # Rebuild the fixture's fixed key sequences locally. The case name and
    # a mutually consistent pair of truncated receipts cannot prove delivery.
    raw = load_raw(Path(__file__).with_name("native-pty-burst-smoke.py"))
    fixed = {name: (len(keys), b"".join(raw.SPECIAL.get(k, k.encode()) for k in keys))
             for name, keys in raw.cases() if name != "hold"}
    return fixed, raw.RELEASE_GRACE_NS


def check_display(data, app, backend, info, trials):
    if info.get("backend", "x11") != backend:
        raise RuntimeError(f"Unexpected display backend for {app}")
    if backend != "wayland":
        return
    from native_wayland_desktop import check_surface
    session = check_surface(data, app, info)
    if "xwayland disable" not in (data / "sway.conf").read_text().splitlines():
        raise RuntimeError(f"Expected a native Wayland seat for {app}")
    sockets = {row["display"] for row in trials}
    display = session.get("display")
    if not display or sockets != {display} or not Path(display).is_absolute():
        raise RuntimeError(f"Expected one private Wayland display path for {app}")
    fixed, release_grace = wayland_cases()
    for row in trials:
        if not row.get("ok"):
            continue
        presses = row.get("physical_presses")
        if ("x11_presses" in row or type(presses) is not int or presses <= 0
                or type(row.get("wayland_acks")) is not int or row["wayland_acks"] != presses):
            raise RuntimeError(f"Invalid Wayland key dispatch evidence for {app}")
        if row["case"] == "stream":
            if row.get("native_ok") is not True or presses != len(row["sent_ns"]):
                raise RuntimeError(f"Incomplete Wayland stream for {app}")
        elif row["case"] == "hold":
            before = bytes.fromhex(row["before_release_hex"])
            held = bytes.fromhex(row["actual_hex"])
            if (presses != 1 or len(before) < 3 or not held.startswith(before)
                    or held != b"h" * len(held) or row["after_release_hex"] != "7a"
                    or row["hold_repeats"] != len(before) - 1 or row["hold_released"] is not True
                    or info.get("hold_repeats") != row["hold_repeats"]
                    or info.get("hold_released") is not True
                    or not 0 <= row["last_input_after_release_ns"] <= release_grace
                    or row["release_ack_ns"] != row["hold_dispatch"]["up_flushed_ns"]):
                raise RuntimeError(f"Incomplete Wayland hold or key release for {app}")
        else:
            count, payload = fixed[row["case"]]
            if (presses != count or row["expected_hex"] != payload.hex()
                    or row["actual_hex"] != payload.hex() or row["expected_bytes"] != len(payload)
                    or row["received_bytes"] != len(payload)):
                raise RuntimeError(f"Wayland input bytes disagree for {app}")


def collect(root, stream_lines=0, rounds=1, *, require_live_input=False, workload=None,
            cadence_ms=None, backend="x11"):
    summary, rows = {}, []
    for app in APPS:
        data = root / app
        info = json.loads((data / "summary.json").read_text())[app]
        work = data / app
        trials = [json.loads(line) for line in (work / "trials.jsonl").read_text().splitlines()]
        chunks = [json.loads(line) for line in (work / "rx.jsonl").read_text().splitlines()]
        raw = b"".join(bytes.fromhex(data) for _, data in chunks)
        # A Wayland hold ends with an independently verified fresh 'z'.
        expected_raw = bytearray(b"q")
        for r in trials:
            expected_raw.extend(bytes.fromhex(r["actual_hex"]))
            if backend == "wayland" and r["case"] == "hold":
                expected_raw.extend(bytes.fromhex(r["after_release_hex"]))
        if raw != expected_raw:
            raise RuntimeError(f"Unaccounted input bytes for {app}")
        cases = ("stream",) * rounds if stream_lines else CASES
        if (tuple(r["case"] for r in trials) != cases or info["total"] != len(cases)
                or info["passed"] != sum(r["ok"] for r in trials)):
            raise RuntimeError(f"Incomplete trial set for {app}")
        check_display(data, app, backend, info, trials)
        for row in trials:
            row["backend"] = backend
        if stream_lines:
            check_stream_settings(info, trials, work, stream_lines, rounds, workload, cadence_ms)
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
        samples = {app: [] for app in APPS}
        for index in range(1, rounds + 1):
            receipt = assess_stream([row for row in rows if row["round"] == index],
                                    require_live_input=require_live_input, samples=samples)
            timing.append(receipt)
            overlap = receipt.get("write_overlap_ns", 0) / 1e6
            print(f'stream {index}: {overlap:.3f} ms of shared writes, '
                  f'timing {"proven" if receipt["timing_proven"] else "inconclusive"}')
        for app in APPS:
            summary[app]["shared_write_key_ms"] = latency_ms(samples[app])
    else:
        for name in dict.fromkeys(r["case"] for r in rows):
            group = [r for r in rows if r["case"] == name]
            receipt = assess_timing(group, name)
            receipt["backend"] = backend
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


def stream_plan(args, parser):
    if isinstance(args.stream_lines, list):
        if args.rounds is not None and args.rounds != len(args.stream_lines):
            parser.error("--rounds must match the number of --stream-lines values")
        args.rounds = len(args.stream_lines)
    elif args.rounds is None:
        args.rounds = 1
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    if args.cadence_ms is not None and args.cadence_ms < 1:
        parser.error("--cadence-ms must be positive")
    if not args.stream_lines and (args.rounds != 1 or args.require_live_input or args.workload or args.cadence_ms):
        parser.error("stream settings require --stream-lines")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sibling = Path(__file__).with_name("native-pty-burst-smoke.py")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--script", type=Path, default=sibling,
                        help="raw PTY test script (default: sibling native-pty-burst-smoke.py)")
    parser.add_argument("--stream-lines", type=lambda value: load_raw(sibling).stream_lines(value),
                        metavar="N[,N,...]", help="synchronize one or more output sizes in each PTY")
    parser.add_argument("--rounds", type=int, help="repeat a single stream size in each live PTY")
    parser.add_argument("--workload", choices=("rgb", "plain", "wide", "mixed"),
                        help="use the same output profile on every display (default rgb)")
    parser.add_argument("--cadence-ms", type=int, help="target streaming key interval (default 150 ms)")
    parser.add_argument("--require-live-input", action="store_true",
                        help="require one complete key delivery per PTY during the shared write interval")
    parser.add_argument("--backend", choices=("x11", "wayland"), default="x11")
    parser.add_argument("--pointer-client", type=Path, help="Wayland native-pointer beside native-keyboard")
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
    stream_plan(args, parser)
    if args.backend == "wayland":
        if not args.pointer_client or args.pointer_client.name != "native-pointer":
            parser.error("provide --pointer-client /path/to/native-pointer")
        args.pointer_client = args.pointer_client.absolute()
        for client in (args.pointer_client, args.pointer_client.with_name("native-keyboard")):
            if not client.is_file() or not os.access(client, os.X_OK):
                parser.error(f"missing executable fixture {client}")
    elif args.pointer_client:
        parser.error("--pointer-client requires --backend wayland")
    os.umask(0o077)
    root = args.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    env = os.environ.copy()
    for key in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET", "SWAYSOCK", "DISPLAY", "XAUTHORITY",
                "DBUS_SESSION_BUS_ADDRESS", "JTERM_PRIVATE_PTY_TEST", "PYTHONOPTIMIZE"):
        env.pop(key, None)
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    children = {}
    try:
        for index, name in enumerate(APPS):
            cmd = [sys.executable, str(Path(__file__).resolve()), "--worker", name,
                   str(bins[name]), str(args.script.resolve()), str(root),
                   json.dumps(args.stream_lines or 0), str(args.rounds),
                   json.dumps(args.workload), json.dumps(args.cadence_ms)]
            if args.backend == "wayland":
                cmd.append(json.dumps(str(args.pointer_client)))
            else:
                cmd[:0] = ["xvfb-run", "-n", str(args.display_start + index), "-s",
                           "-screen 0 1700x1100x24 -nolisten tcp", "dbus-run-session", "--"]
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
        passed = collect(root, args.stream_lines, args.rounds, require_live_input=args.require_live_input,
                         workload=args.workload, cadence_ms=args.cadence_ms, backend=args.backend)
        return int(not passed or any(child.returncode for child in children.values()))
    finally:
        stop_workers(root, children)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--worker"]:
        sys.exit(worker(sys.argv[2], sys.argv[3], Path(sys.argv[4]), Path(sys.argv[5]),
                        *map(json.loads, sys.argv[6:])))
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(130)
