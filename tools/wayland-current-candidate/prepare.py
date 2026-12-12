"""Make one temporary candidate lock closure; never change a frontend repository."""
import json
from pathlib import Path
import re
import sys
import tomllib

FROZEN = "5e8ccc642516810c90622a7f793af10a5d0a3537"
PREFIX = "git+https://github.com/beamiter/jterm_core.git?rev="


def engine_entries(lock, rev):
    return [p for p in lock if p.get("source", "").startswith(PREFIX)
            and p["source"] == f"{PREFIX}{rev}#{rev}"]


def prepare(rev):
    for path, count in [(Path("Cargo.toml"), 4), (Path("Cargo.lock"), 6)]:
        data = path.read_text()
        if path.name == "Cargo.lock":
            old = f"{PREFIX}{FROZEN}#{FROZEN}"
            new = f"{PREFIX}{rev}#{rev}"
        else:
            old = f'rev = "{FROZEN}"'
            new = f'rev = "{rev}"'
        assert data.count(old) == count, (path, data.count(old))
        path.write_text(data.replace(old, new))


def verify(rev, evidence):
    old = tomllib.loads((evidence / "frozen.Cargo.lock").read_text())["package"]
    new = tomllib.loads(Path("Cargo.lock").read_text())["package"]
    required = {"jterm_core", "jterm_gtk_view", "jterm_runtime", "jterm_engine"}
    assert required <= {p["name"] for p in engine_entries(old, FROZEN)}
    assert required <= {p["name"] for p in engine_entries(new, rev)}
    assert len(engine_entries(new, rev)) == sum(
        p.get("source", "").startswith(PREFIX) for p in new
    ), "mixed core revisions"
    def preserved(packages):
        return {(p["name"], p["version"], p.get("source", ""), p.get("checksum", ""))
                for p in packages if p.get("source") and not p["source"].startswith(PREFIX)}
    removed = sorted(preserved(old) - preserved(new))
    added = sorted(preserved(new) - preserved(old))
    report = {"front_end_revision": (evidence / "frontend-revision.txt").read_text().strip(),
              "core_revision": rev, "non_core_removed": removed, "non_core_added": added,
              "core_packages": [p["name"] for p in engine_entries(new, rev)]}
    (evidence / "closure.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report), flush=True)
    # A wholesale registry update is not an isolated keyboard comparison.
    assert not removed, removed
    assert all(p[2].startswith("registry+") for p in added), added


if __name__ == "__main__":
    mode, rev, evidence = sys.argv[1:]
    assert re.fullmatch(r"[0-9a-f]{40}", rev) and rev != FROZEN
    if mode == "prepare":
        prepare(rev)
    elif mode == "verify":
        verify(rev, Path(evidence))
    else:
        raise SystemExit(mode)
