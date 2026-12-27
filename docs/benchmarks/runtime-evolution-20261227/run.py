"""Compare the queue and helper-event paths in two builds of the same probe."""
import argparse
import csv
import json
import os
from pathlib import Path
import random
import shutil
import statistics
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
BASE = "c9295f52"
MANIFEST = """[package]
name = "jterm_runtime_measure"
version = "0.0.0"
edition = "2021"
publish = false
[workspace]
[features]
count = []
linux-pty = []
[dependencies]
rustix = { version = "1.1", features = ["time", "fs", "event"] }
serde = { version = "1", features = ["derive", "rc"] }
serde_json = "1"
jterm_engine = { path = ENGINE }
"""


def prepare(folder, baseline):
    src = folder / "src"
    remote = src / "remote"
    remote.mkdir(parents=True, exist_ok=True)
    engine = json.dumps(str(ROOT / "crates/jterm_engine"))
    (folder / "Cargo.toml").write_text(MANIFEST.replace("ENGINE", engine))
    shutil.copyfile(ROOT / "Cargo.lock", folder / "Cargo.lock")
    shutil.copyfile(HERE / "probe.rs", src / "main.rs")

    def copy(path, destination):
        if baseline:
            data = subprocess.check_output(["git", "show", f"{BASE}:{path}"], cwd=ROOT)
            destination.write_bytes(data)
        else:
            shutil.copyfile(ROOT / path, destination)

    runtime = "crates/jterm_runtime/src"
    copy(f"{runtime}/process_input_budget.rs", src / "process_input_budget.rs")
    copy(f"{runtime}/pty_session/input_queue.rs", src / "input_queue.rs")
    client = "crates/jterm_remote_client/src"
    copy(f"{client}/lib.rs", remote / "mod.rs")
    if not baseline:
        for path in (ROOT / client).glob("*.rs"):
            if path.name != "lib.rs":
                shutil.copyfile(path, remote / path.name)
    with (remote / "mod.rs").open("a") as out:
        out.write("""
pub(super) fn exercise(bytes: &[u8]) {
    std::hint::black_box(Event::decode(bytes).unwrap());
}
""")


def build(folder, target, suffix):
    command = ["cargo", "build", "--offline", "--release", "--jobs", "1", "--target-dir", target]
    if suffix == "count":
        command.extend(["--features", "count"])
    subprocess.run(command, cwd=folder, check=True)
    shutil.copyfile(target / "release/jterm_runtime_measure", folder / suffix)
    (folder / suffix).chmod(0o700)


def run(folder, suffix):
    lines = subprocess.check_output([folder / suffix], text=True).splitlines()
    return {name: (float(cpu), int(calls), int(size))
            for name, cpu, calls, size in csv.reader(lines)}


def compare(tmp, args):
    pair = [tmp / "base", tmp / "current"]
    target = Path(os.environ.get("CARGO_TARGET_DIR", tmp / "target")).resolve()
    for folder in pair:
        prepare(folder, folder == pair[0])
        for suffix in ("cpu", "count"):
            build(folder, target, suffix)
    if args.cpu is not None:
        os.sched_setaffinity(0, {args.cpu})
    costs = [run(folder, "count") for folder in pair]
    times = [{name: [] for name in costs[0]} for _ in pair]
    orders = [(0, 1), (1, 0)] * args.pairs
    random.Random(9217).shuffle(orders)
    for order in orders:
        for index in order:
            for name, row in run(pair[index], "cpu").items():
                times[index][name].append(row[0])
    print("case,base_ns,current_ns,change,base_calls,current_calls,base_bytes,current_bytes")
    for name in costs[0]:
        base, current = [statistics.median(cases[name]) for cases in times]
        print(f"{name},{base:.1f},{current:.1f},{current/base-1:+.1%}",
              costs[0][name][1], costs[1][name][1], costs[0][name][2], costs[1][name][2],
              sep=",")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pairs", type=int, default=6, help="pairs of AB and BA runs")
    parser.add_argument("--cpu", type=int, help="optional Linux logical CPU")
    options = parser.parse_args()
    if options.pairs < 1:
        parser.error("--pairs must be positive")
    with tempfile.TemporaryDirectory() as work:
        compare(Path(work), options)
