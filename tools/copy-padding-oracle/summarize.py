#!/usr/bin/env python3
"""Record actual xterm PRIMARY bytes and separately proven no-owner actions."""
import base64
import json
from pathlib import Path
import sys

corpus, whole, byte, output = map(Path, sys.argv[1:])
cases = json.loads(corpus.read_text())["cases"]
assert len(cases) == 41 and len({x["id"] for x in cases}) == 41
requested = {x["id"]: x for x in cases}
modes = {}
for path, mode in ((whole, "whole"), (byte, "byte")):
    d = json.loads(path.read_text())
    assert d["fragmentation"] == mode
    assert d["oracle"]["version"] == "XTerm(398)"
    assert len(d["records"]) == len(cases)
    obtained = {}
    for obs in d["records"]:
        name = obs["id"]
        case = requested[name]
        assert name not in obtained
        assert obs["selection"] == case["selection"] and obs["fragmentation"] == mode
        assert obs["process_exit"] == 0
        cols = case["cols"]
        for op in case["operations"]:
            if "resize" in op:
                rows, cols = op["resize"]
                assert obs["resize_reports"][-1]["cols"] == cols
        assert obs["geometry"] == {"rows": 4, "cols": cols}
        if case["selection"]["end"][0] == 1 and not any("resize" in op for op in case["operations"]):
            want_cpr = [1, 2] if name == "erase-el0-hard-break" else [2, 4]
        else:
            want_cpr = [2, 2]
        assert obs["cpr"] == want_cpr
        proof = obs["x11"]
        assert proof["transport"] == "PRIMARY UTF8_STRING"
        assert proof["window_geometry"]["map_state"] == 2
        assert [point["cell"] for point in proof["mouse_points"]] == [
            case["selection"]["start"], case["selection"]["end"]]
        negative = (name.startswith("grow8-to-") and name.endswith("-to-edge")
                    and case["selection"]["start"][1] >= 9)
        if negative:
            assert obs["status"] == "error" and obs["capture_phase"] == "mouse-selection"
            assert obs["error"] == "RuntimeError: PRIMARY owner is not a window of the current xterm"
            assert proof["owner_transitions"] == [0]
            assert "copy_hex" not in obs and "property" not in proof
            item = {"transport": "no_primary_owner", "copy_hex": None}
        else:
            assert obs["status"] == "observed" and obs["capture_phase"] == "complete"
            assert obs["selection_target"] == "UTF8_STRING" and proof["selection_owner"] in proof["window_tree"]
            payload = bytes.fromhex(obs["copy_hex"])
            assert payload == base64.b64decode(obs["copy_base64"], validate=True)
            assert len(payload) == obs["copy_bytes"]
            item = {"transport": "primary_utf8", "copy_hex": payload.hex(),
                    "copy_utf8": payload.decode("utf-8")}
        obtained[name] = dict(item, cpr=obs["cpr"], selection=obs["selection"], geometry=obs["geometry"])
    modes[mode] = obtained
assert modes["whole"] == modes["byte"]
records = modes["whole"]
assert sum(row["transport"] == "no_primary_owner" for row in records.values()) == 6
output.write_text(json.dumps({
    "scope": "xterm398 only; no owner is a distinct transport state, never empty clipboard bytes",
    "cases": len(records), "byte_receipts_each_mode": 35, "no_owner_actions_each_mode": 6,
    "fragmentation_equivalent": True, "observations": records,
}, indent=2) + "\n")
print(json.dumps({name: row.get("copy_utf8", row["transport"]) for name, row in records.items()}))
