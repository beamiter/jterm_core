"""Vary the number of randomized trailing Han glyphs on a fixed 22-glyph row."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import random
import runpy
import statistics
import subprocess
import tempfile

TEXT = "终端日志仓库构建审查状态数据输出批量写入成功"
ALPHABET = TEXT + "文本窗口会话权限网络模型记录操作"


def stream(count):
    rng = random.Random(20261210)
    prefix = TEXT[:len(TEXT) - count]
    lines = ["\x1b[3J\x1b[H"]
    for row in range(512):
        suffix = "".join(rng.choices(ALPHABET, k=count))
        lines.append(f"{row:04d} \x1b[1;38;2;51;122;173m{prefix}{suffix}\x1b[0m\r\n")
    return "".join(lines).encode()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--trials", type=int, default=10)
    args = parser.parse_args()
    if args.cpu not in os.sched_getaffinity(0) or args.trials < 1:
        parser.error("expected available CPU and positive trial count")
    os.sched_setaffinity(0, {args.cpu})
    binaries = [args.baseline.resolve(), args.candidate.resolve()]
    probe = Path(__file__).resolve().parents[3] / "scripts/terminal-performance/native-peer-ingest.py"
    controls = runpy.run_path(str(probe))["workloads"](True, True, True, True, True)
    for length, name in ((4, "fixed-shape-fields"), (len(TEXT), "fixed-shape-entropy")):
        if stream(length) != controls[name][0]:
            raise ValueError(f"{name}: input mismatch")
    report = dict(cpu=args.cpu, trials=args.trials, status="failed", cases=[],
                  binaries=[hashlib.sha256(p.read_bytes()).hexdigest() for p in binaries])
    with tempfile.TemporaryDirectory() as temp, args.output.open("x") as output:
        try:
            path = Path(temp) / "han.bin"
            for length in range(len(TEXT) + 1):
                data = stream(length)
                path.write_bytes(data)
                repeats = math.ceil(8 * 1024**2 / len(data))
                depth = 473
                times = [[], []]
                digest = None
                for trial in range(args.trials):
                    for index in (trial % 2, 1 - trial % 2):
                        out = subprocess.check_output([binaries[index], path, str(repeats), "1024"],
                                                      timeout=90)
                        header, state = out.split(b"\n", 1)
                        kind, wall, cpu, *geometry = header.split()
                        if (kind != b"M" or min(int(wall), int(cpu)) <= 0 or
                                list(map(int, geometry)) != [39, 0, depth, 120, 40]):
                            raise ValueError(header)
                        current = hashlib.sha256(state).hexdigest()
                        if digest is not None and digest != current:
                            raise ValueError(f"{length}: styled projection changed")
                        digest = current
                        times[index].append(int(cpu))
                ratio = statistics.median(before / after for before, after in zip(*times))
                report["cases"].append(dict(random_glyphs=length, cpu_ns=times, repeats=repeats,
                                            payload_bytes=len(data), input_sha256=hashlib.sha256(data).hexdigest(),
                                            projection_sha256=digest, paired_ratio=ratio))
                print(length, f"{100 * (ratio - 1):+.2f}%", flush=True)
            report["status"] = "matched"
        finally:
            json.dump(report, output, separators=(",", ":"))
            output.write("\n")


if __name__ == "__main__":
    main()
