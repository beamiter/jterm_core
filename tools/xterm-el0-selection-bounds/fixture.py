#!/usr/bin/env python3
"""Generate and compare xterm398 receipts needed before choosing EL0 copy bounds."""
import argparse
import json
from pathlib import Path

CSI = "\x1b["


def cases():
    cols = 12
    cup = lambda row, col: f"{CSI}{row};{col}H"
    authored = "A  B"
    base = authored + "X" * (cols - len(authored)) + "I"
    erased = base + cup(1, 5) + CSI + "K"
    yield "erased-cross-line", erased, [0, 0], [1, 1]
    yield "erased-prefix-only", erased, [0, 0], [0, 4]
    yield "erased-prefix-and-tail-within-row", erased, [0, 0], [0, 8]
    yield "erased-edge-within-row", erased, [0, 0], [0, 12]
    yield "erase-bce-within-row", base + cup(1, 5) + CSI + "44m" + CSI + "K" + CSI + "0m", [0, 0], [0, 8]
    yield "rewrite-after-el0", erased + cup(1, 8) + "Z", [0, 0], [1, 1]
    yield "rewrite-explicit-spaces-after-el0", erased + cup(1, 6) + "  ", [0, 0], [1, 1]
    yield "rewrite-after-el0-partial", erased + cup(1, 8) + "Z", [0, 2], [0, 11]
    yield "erase-starts-on-wide-continuation", "A界" + "X" * 9 + "I" + cup(1, 3) + CSI + "K", [0, 0], [1, 1]
    yield "erase-after-intact-wide-cell", "A界" + "X" * 9 + "I" + cup(1, 4) + CSI + "K", [0, 0], [1, 1]
    yield "no-erase-authored-control", authored + " " * 8 + "I" + cup(1, 5), [0, 0], [1, 1]


def main(out, summarize):
    corpus = {"schema_version": 1, "cases": [
        {"id": name, "rows": 4, "cols": 12, "operations": [{"write": body}],
         "selection": {"start": start, "end": end}, "categories": ["frost-el0", "selection"]}
        for name, body, start, end in cases()
    ]}
    if not summarize:
        out.mkdir(parents=True, exist_ok=True)
        (out / "corpus.json").write_text(json.dumps(corpus, ensure_ascii=False, indent=2) + "\n")
        return
    zipped = {}
    for mode in ("whole", "byte"):
        doc = json.loads((out / mode / "oracle.json").read_text())
        assert doc["oracle"]["version"] == "XTerm(398)", doc["oracle"]
        assert len(doc["records"]) == len(corpus["cases"])
        for item, case in zip(doc["records"], corpus["cases"], strict=True):
            assert item["id"] == case["id"]
            assert item["status"] == "observed" and item["selection_target"] == "UTF8_STRING", item
            assert item["geometry"] == {"rows": 4, "cols": 12} and item["selection"] == case["selection"], item
            row = {"hex": item["copy_hex"], "cpr": item["cpr"], "selection": item["selection"]}
            if mode == "whole":
                zipped[item["id"]] = row
            else:
                assert row == zipped[item["id"]], item
    assert bytes.fromhex(zipped["erased-cross-line"]["hex"]) == b"A  B\nI"
    assert bytes.fromhex(zipped["no-erase-authored-control"]["hex"]) == b"A  B" + b" " * 8 + b"I"
    (out / "copy-bounds.json").write_text(json.dumps(zipped, indent=2) + "\n")
    print(json.dumps(zipped))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    parser.add_argument("--summarize", action="store_true")
    args = parser.parse_args()
    main(args.out, args.summarize)
