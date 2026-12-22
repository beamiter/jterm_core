#!/usr/bin/env python3
"""Summarize exact xterm PRIMARY bytes without trimming or normalizing."""
import base64
import json
from pathlib import Path
import sys

corpus, whole, byte, output = map(Path, sys.argv[1:])
requested = json.loads(corpus.read_text())["cases"]
expected = {case["id"]: case for case in requested}
assert len(expected) == len(requested) > 0
observations = {}
digest = None
for file, mode in ((whole, "whole"), (byte, "byte")):
    envelope = json.loads(file.read_text())
    assert envelope["fragmentation"] == mode
    digest = digest or envelope["corpus_sha256"]
    assert envelope["corpus_sha256"] == digest
    receipts = {record["id"]: record for record in envelope["records"]}
    assert set(receipts) == set(expected) and len(receipts) == len(envelope["records"])
    for name, row in receipts.items():
        assert row["status"] == "observed", (name, mode, row)
        payload = bytes.fromhex(row["copy_hex"])
        assert payload == base64.b64decode(row["copy_base64"], validate=True)
        assert row["selection"] == expected[name]["selection"]
        assert row["fragmentation"] == mode and row["copy_bytes"] == len(payload)
        assert row["process_exit"] == 0 and row["selection_target"] == "UTF8_STRING"
        assert row["geometry"] and len(row["cpr"]) == 2
        packet = {
            "copy_hex": payload.hex(), "copy_utf8": payload.decode("utf-8"),
            "selection": row["selection"], "cpr": row["cpr"], "geometry": row["geometry"],
        }
        if mode == "byte":
            assert observations[name] == packet, (name, observations[name], packet)
        else:
            observations[name] = packet
report = {
    "scope": "xterm398 PRIMARY reference only; no jterm behavior claim",
    "cases": len(requested), "receipts": 2 * len(requested),
    "fragmentation_equivalent": True, "corpus_sha256": digest,
    "observations": observations,
}
output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n")
