"""Validate the transient scroll and live text read measurements."""
from collections import defaultdict
from hashlib import sha256
import json
from pathlib import Path
import runpy
from statistics import geometric_mean
from zipfile import ZipFile

HERE = Path(__file__).resolve().parent
SCRIPTS = HERE.parents[2] / "scripts/terminal-performance"
SCROLL = runpy.run_path(str(SCRIPTS / "check-hosted-panel.py"))
READS = runpy.run_path(str(SCRIPTS / "observe-panel.py"))


def reports(name, digest):
    path = HERE / name
    if sha256(path.read_bytes()).hexdigest() != digest:
        raise ValueError(f"{name} digest changed")
    with ZipFile(path) as archive:
        for member in archive.namelist():
            yield member, json.loads(archive.read(member))


def scroll():
    cases = ["ascii-scroll"] + [name for name, _, _ in SCROLL["PANEL"]["cases"]("scroll")]
    candidate = None
    for name, data in reports(
        "scroll.zip", "ebc9cf167f97c2f5931150a84f8f007ce21a9bf56ed5c39565390523a7301b3e"
    ):
        stats = SCROLL["verify"](data)
        if [row["name"] for row in data["cases"]] != cases or data["saved_rows"] != 0:
            raise ValueError(f"{name} inputs or depth changed")
        candidate = candidate or data["binaries"]["candidate"]
        if data["binaries"]["candidate"] != candidate:
            raise ValueError("candidate changed")
        for peer, values in stats.items():
            print(name, peer, values["faster"], values["matched"], round(values["geomean"], 4))


def reads():
    binary_ids = None
    for name, data in reports(
        "reads.zip", "96778fd50f15184f9364f228c94d4cfbe62fc54f7f3c3368669591794070c95c"
    ):
        if tuple(row["name"] for row in data["cases"]) != READS["DEFAULTS"]:
            raise ValueError(f"case list changed in {name}")
        if data["trials"] != 8 or data["mib"] != 4:
            raise ValueError("trial volume changed")
        binary_ids = binary_ids or data["binaries"]
        if data["binaries"] != binary_ids:
            raise ValueError("reader binaries changed")
        groups = defaultdict(list)
        for _, mode, stride, result in READS["verify"](data):
            old, new = result["baseline"], result["candidate"]
            ratios = [old[0] / new[0]]
            if mode != "feed":
                ratios.extend([new[1] / old[1], new[2] / old[2]])
            groups[mode, stride].append(ratios)
        for (mode, stride), samples in groups.items():
            values = [round(geometric_mean(column), 4) for column in zip(*samples, strict=True)]
            print(name, mode, stride, sum(row[0] > 1 for row in samples), len(samples), *values)


if __name__ == "__main__":
    scroll()
    reads()
