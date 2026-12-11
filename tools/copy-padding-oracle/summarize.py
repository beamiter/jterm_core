#!/usr/bin/env python3
"""Require real xterm ownership, geometry and signed mouse/input coordinates."""
import base64
import json
from pathlib import Path
import sys

corpus, whole, byte, output = map(Path, sys.argv[1:])
cases = json.loads(corpus.read_text())["cases"]
assert len(cases) == 4
requested = {case["id"]: case for case in cases}
known = {"alternate-height-grow": "A\nB\nC",
         "erase-el0-hard-break": "A\nI",
         "selection-hard-newline": "bc\nde",
         "hard-explicit-two": "bc  \nde"}
assert set(requested) == set(known)
modes = {}
for path, mode in ((whole, "whole"), (byte, "byte")):
    dump = json.loads(path.read_text())
    assert dump["fragmentation"] == mode and dump["oracle"]["version"] == "XTerm(398)"
    assert len(dump["records"]) == len(cases)
    observed = {}
    for result in dump["records"]:
        name = result["id"]
        case = requested[name]
        assert name not in observed and result["fragmentation"] == mode
        assert result["status"] == "observed" and result["process_exit"] == 0
        assert result["capture_phase"] == "complete" and result["selection_target"] == "UTF8_STRING"
        assert result["selection"] == case["selection"]
        rows, cols = case["rows"], case["cols"]
        for op in case["operations"]:
            if "resize" in op:
                rows, cols = op["resize"]
                assert result["resize_reports"][-1]["cols"] == cols
        assert result["geometry"] == {"rows": rows, "cols": cols}
        proof = result["x11"]
        assert proof["transport"] == "PRIMARY UTF8_STRING" and proof["window_geometry"]["map_state"] == 2
        assert proof["selection_owner"] in proof["window_tree"]
        assert [p["cell"] for p in proof["mouse_points"]] == [
            case["selection"]["start"], case["selection"]["end"]]
        payload = bytes.fromhex(result["copy_hex"])
        assert payload == base64.b64decode(result["copy_base64"], validate=True)
        assert result["copy_bytes"] == len(payload) and payload.decode() == known[name]
        observed[name] = dict(transport="primary_utf8", copy_hex=payload.hex(),
                              cpr=result["cpr"], selection=result["selection"],
                              geometry=result["geometry"])
    modes[mode] = observed
assert modes["whole"] == modes["byte"]
output.write_text(json.dumps({"observations": modes["whole"]}, indent=2) + "\n")
print(json.dumps(modes["whole"]), flush=True)
