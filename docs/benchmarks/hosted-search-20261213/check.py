"""Check every series witness and reconstruct each original timed CSV."""
from hashlib import sha256
from itertools import product
import json
from pathlib import Path
from statistics import median
import sys
from zipfile import ZipFile

from measure import ENGINES, HEADER, ORDERS, SERIES

HERE = Path(__file__).resolve().parent
DIGEST = "caaebf22c805db6f0c40028112c117b2fe1948ff81a414599feab311327bd50b"
STREAMS = ("short", "log", "repeat", "entropy", "cjk", "clusters", "wrap")
BURSTS = (0, 1, 1, 1, 1, 1, 1, 1, 1, 5, 13, 37, 64, 65, 2, 31, 7, 4)


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def verify_witness(series, rows):
    corpora = ("mixed", "mixed_style") if series == "query" else STREAMS
    probes = 34 if series == "query" else len(BURSTS)
    positions = [(row[0], int(row[3])) for row in rows]
    require(positions == list(product(corpora, range(probes))), "query order")
    require(sum(int(row[6]) for row in rows) == (20 if series == "query" else 18),
            "unexpected match count")
    seen = set()
    for r in rows:
        corpus, size, charge, index, literal = r[:5]
        size, index = int(size), int(index)
        query = bytes.fromhex(literal)
        query.decode()
        require(0 < len(query) <= 128 and (corpus, literal) not in seen, "invalid query")
        seen.add((corpus, literal))
        steps, hit, revision, offset, total, count, start, end = map(int, r[5:13])
        text = bytes.fromhex(r[13])
        text.decode()
        low, high = map(int, r[14:])
        require(0 < int(charge) <= 8 * 1024**2 and high - low == size > 0, "archive extent")
        if index:
            delta = BURSTS[index] if series == "append" else 0
            require(high - previous == delta * (3 if corpus == "wrap" else 1), "append count")
        previous = high
        if hit:
            require(index > 0 and hit == 1 and revision > 0 and total == size, "match source")
            require(offset == (steps - 1) * 64 and count == min(64, size - offset), "match rows")
            require(0 <= start < end <= len(text) and text[start:end] == query, "match range")
            require(text.rfind(query) == start, "newest match")
        else:
            require(steps == (size + 63) // 64, "incomplete scan")
            require(not any([revision, offset, total, count, start, end, text]), "miss fields")


def verify(d):
    require(d["header"] == HEADER and set(d["witness"]) == set(SERIES), "schema")
    require(d["trials"] > 0 and d["trials"] % len(ORDERS) == 0, "launch order")
    require(len(set(d["binaries"].values())) == len(ENGINES), "engine builds")
    for name, witness in d["witness"].items():
        verify_witness(name, witness)
    for left, right in zip(d["witness"]["stable"], d["witness"]["append"], strict=True):
        require(left[3:5] == right[3:5], "stream queries differ")
        if left[3] == "0":
            require(left == right, "initial archives differ")
    order = ((cpu, trial, series, label) for cpu in d["cpus"]
             for trial in range(d["trials"]) for series in SERIES
             for label in ORDERS[trial % len(ORDERS)])
    for expected, run in zip(order, d["runs"], strict=True):
        require(tuple(run[:4]) == expected, "missing or reordered run")
        _, _, name, _, digest, values = run
        csv = [HEADER]
        for w, times in zip(d["witness"][name], values, strict=True):
            require(len(times) == 2 and all(type(t) is int and t > 0 for t in times), "timers")
            csv.append(",".join(w[:5] + list(map(str, times)) + w[5:]))
        require(sha256(("\n".join(csv) + "\n").encode()).hexdigest() == digest, "CSV digest")


def summarize(d):
    print("cpu series group clock before_ms indexed_ms updated_ms before/updated")
    for cpu, name in product(d["cpus"], SERIES):
        rows = d["witness"][name]
        groups = {"first": [r[3] == "0" for r in rows],
                  "miss": [r[3] != "0" and r[6] == "0" for r in rows],
                  "hit": [r[6] == "1" for r in rows],
                  "all": [True] * len(rows)}
        for group, include in groups.items():
            for k, clock in enumerate(("wall", "thread")):
                med = [median(sum(v[k] for v, take in zip(times, include) if take)
                              for c, _, s, label, _, times in d["runs"]
                              if (c, s, label) == (cpu, name, engine)) / 1e6 for engine in ENGINES]
                print(cpu, name, group, clock, *(f"{v:.3f}" for v in med), f"{med[0]/med[2]:.2f}")


if __name__ == "__main__":
    if len(sys.argv) == 1:
        path = HERE / "measurements.zip"
        require(sha256(path.read_bytes()).hexdigest() == DIGEST, "published archive digest")
    else:
        path = Path(sys.argv[1])
    with ZipFile(path) as archive:
        data = json.loads(archive.read("search.json"))
    verify(data)
    summarize(data)
