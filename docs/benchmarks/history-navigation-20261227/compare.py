"""Run or summarize paired Linux history_operation_baseline binaries."""
import argparse
import csv
import hashlib
import io
import json
from pathlib import Path
import statistics
import subprocess
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

SERIES = {"stable": 126, "append": 126, "short": 50, "query": 68}
HEADER = (
    "corpus,rows,bytes,query_index,query_hex,wall_ns,thread_cpu_ns,steps,found,"
    "revision,offset,total_rows,row_count,start,end,text_hex,extent_start,extent_end"
).split(",")
ARMS = ("before", "after")


def measure(binaries, repeats, run):
    report = {
        "binaries": {
            k: hashlib.sha256(path.read_bytes()).hexdigest() for k, path in binaries.items()
        },
        "header": HEADER,
        "results": {},
        "trials": [],
    }
    for i in range(repeats):
        trial = {}
        for series, count in SERIES.items():
            trial[series] = {}
            for arm in ARMS if i % 2 == 0 else ARMS[::-1]:
                data = run(i, arm, series)
                header, *rows = csv.reader(io.StringIO(data))
                if (
                    header != HEADER
                    or len(rows) != count
                    or any(len(row) != len(HEADER) for row in rows)
                ):
                    raise ValueError(f"{i}/{series}/{arm}: incomplete output")
                # Store identical witnesses once, preserving both clocks for every observation.
                results = [row[:5] + row[7:] for row in rows]
                reference = report["results"].setdefault(series, results)
                if reference != results:
                    n = next(n for n in range(count) if results[n] != reference[n])
                    raise ValueError(f"{i}/{series}/{arm}: result differs on row {n}")
                trial[series][arm] = [[int(row[5]), int(row[6])] for row in rows]
        report["trials"].append(trial)
    return report


def save(report, path):
    with ZipFile(path, "x") as archive:
        archive.writestr(
            ZipInfo("paired.json"), json.dumps(report, separators=(",", ":")), ZIP_DEFLATED
        )


def summarize(report):
    trials = report["trials"]
    if report["header"] != HEADER or not trials or len(trials) % 2:
        raise ValueError("unexpected header or unbalanced trial count")
    print(f"{len(trials)} pairs, median thread CPU per group (ms)")
    print("series corpus phase before after change")
    for series, count in SERIES.items():
        results = report["results"][series]
        if len(results) != count:
            raise ValueError(f"incomplete {series} witnesses")
        groups = {}
        for n, row in enumerate(results):
            if len(row) != len(HEADER) - 2:
                raise ValueError(f"incomplete {series} result at {n}")
            phase = "first" if row[3] == "0" else "rest"
            groups.setdefault((row[0], phase), []).append(n)
        for i, trial in enumerate(trials):
            pair = trial[series]
            if tuple(pair) != (ARMS if i % 2 == 0 else ARMS[::-1]):
                raise ValueError(f"unbalanced order at {i}/{series}")
            for times in pair.values():
                if len(times) != count or any(wall < 0 or cpu <= 0 for wall, cpu in times):
                    raise ValueError(f"incomplete timing at {i}/{series}")
        for (corpus, phase), indices in groups.items():
            before, after = (
                statistics.median(
                    sum(trial[series][arm][n][1] for n in indices) for trial in trials
                )
                / 1e6
                for arm in ARMS
            )
            print(series, corpus, phase, f"{before:.3f} {after:.3f} {after/before-1:+.1%}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", type=Path)
    parser.add_argument("--after", type=Path)
    parser.add_argument("--pairs", type=int, default=32)
    parser.add_argument("--file", type=Path)
    args = parser.parse_args()
    if not (args.before or args.after):
        with ZipFile(args.file or Path(__file__).with_name("measurements.zip")) as archive:
            summarize(json.loads(archive.read("paired.json")))
        return
    if not (args.before and args.after) or args.pairs < 2 or args.pairs % 2:
        parser.error("provide both binaries and an even, positive number of pairs")
    if not args.file or args.file.exists():
        parser.error("provide a fresh output path with --file")
    binaries = {k: getattr(args, k).resolve() for k in ARMS}

    def run(_, arm, series):
        return subprocess.check_output([binaries[arm], f"--{series}-series"], encoding="ascii")

    report = measure(binaries, args.pairs, run)
    summarize(report)
    save(report, args.file)


if __name__ == "__main__":
    main()
