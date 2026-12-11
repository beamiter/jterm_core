#!/usr/bin/env python3
"""Associate paint-ready timestamps with the independently observed marker commit."""
import collections
import json
from pathlib import Path
import sys

root = Path(sys.argv[1])
observed = collections.defaultdict(list)
counts = collections.Counter()
for proof in sorted(root.glob("*-current/external-verified.json")):
    rows = json.loads(proof.read_text())["rows"][3:]
    log = (proof.parent / "application.log").read_text()
    events = [json.loads(line.split("JTERM_SCROLL_STAGE_TRACE ", 1)[1])
              for line in log.splitlines() if line.startswith("JTERM_SCROLL_STAGE_TRACE ")]
    assert events, proof.parent
    for row in rows:
        marker = int(row["marker"], 16)
        before_marker = row["pty_marker_write_ns"]
        commit = row["commit_ns"]
        matched = [x for x in events if x["marker"] == marker
                   and before_marker - 1000 <= x["viewport_us"] * 1000 <= x["paint_done_us"] * 1000
                   <= commit + 1000]
        if not matched:
            raise AssertionError((proof.parent.name, marker, "no time-bracketed marker paint"))
        trace = min(matched, key=lambda x: x["paint_done_us"])
        a,b,c,d,e = (trace[k] for k in ("enter_us","viewport_us","view_us","view_done_us","paint_done_us"))
        assert a <= b <= c <= d <= e
        ns = lambda x: x * 1000
        worker = trace.get("worker_us", 0) * 1000
        has_worker = before_marker - 1000 <= worker <= ns(b) + 1000
        item = dict(marker=row["marker"], block=proof.parent.name,
                    worker_to_viewport_ms=(ns(b)-worker)/1e6 if has_worker else None,
                    marker_write_to_worker_ms=(worker-before_marker)/1e6 if has_worker else None,
                    marker_write_to_viewport_ms=(ns(b)-before_marker)/1e6,
                    viewport_call_ms=(ns(b-a))/1e6,
                    prepared_view_call_ms=(ns(d-c))/1e6,
                    done_to_commit_ms=(commit-ns(e))/1e6,
                    total_ms=(row["presented_ns"]-row["pty_read_ns"])/1e6)
        observed[proof.parent.name].append(item)
        counts["matches"] += 1
        counts["worker_matches"] += int(has_worker)
assert len(observed) == 6 and counts["matches"] == 144, counts
result = dict(scope="instrumented current Linux GTK pane + independent software Wayland commit; not a product performance ranking",
              observations=observed)
(root / "paint-stages.json").write_text(json.dumps(result, indent=2)+"\n")
print(json.dumps({"trace_paths":len(observed),"trace_joins":counts["matches"], "worker_joins":counts["worker_matches"]}))
