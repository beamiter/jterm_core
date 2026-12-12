"""Apply one current ASCII punctuation arm only to the pinned temporary engine."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

OLD = "5e8ccc642516810c90622a7f793af10a5d0a3537"
SOURCE = f"git+https://github.com/beamiter/jterm_core.git?rev={OLD}#{OLD}"
PATH = "crates/jterm_engine/src/input.rs"
GIT_BLOB = "6a451555571797375ebb66edb80738392f544052"
ARM = "            b'!'..=b'~' if !ascii.is_ascii_uppercase() => ascii,\n"


def git(root, *args):
    return subprocess.check_output(["git", "-C", root, *args], text=True).strip()


def baseline(out):
    inputs = [json.loads(p.read_text()) for p in out.rglob("case-09.json")]
    assert len(inputs) == 1, inputs
    d = inputs[0]
    assert d["id"] == "event-only-punctuation" and d["status"] == "failed", d
    assert d["actual_query_hex"] == "1b5b3f3275", d
    assert d["actual_input_hex"] != d["expected_input_hex"], d
    for old_press in ("1b5b34343b3575", "1b5b34363b3575", "1b5b34343b3675"):
        assert old_press in d["actual_input_hex"], d


def patch(evidence):
    info = json.loads((evidence / "frozen-metadata.json").read_text())
    pkgs = [p for p in info["packages"] if p["name"] == "jterm_engine"]
    assert len(pkgs) == 1 and pkgs[0]["source"] == SOURCE, pkgs
    root = Path(pkgs[0]["manifest_path"]).resolve().parents[2]
    assert root.is_relative_to((Path.home() / ".cargo/git/checkouts").resolve()), root
    assert git(root, "rev-parse", "HEAD") == OLD
    assert git(root, "status", "--porcelain", "--untracked-files=no") == ""
    path = root / PATH
    assert git(root, "hash-object", path) == GIT_BLOB
    s = path.read_text()
    lo = s.index("fn legacy_event_only_text_press(")
    hi = s.index("\n/// Report a printable press", lo)
    func = s[lo:hi]
    before = "            b'0' | b'1' | b'9' => ascii,\n"
    assert func.count(before) == 1 and ARM not in func
    path.write_text(s[:lo] + func.replace(before, before + ARM) + s[hi:])
    assert git(root, "diff", "--name-only") == PATH
    (evidence / "encoder-only.diff").write_text(git(root, "diff", "--", PATH) + "\n")
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    (evidence / "patched-encoder.sha256").write_text(f"{digest}  {path}\n")
    print(root)


if __name__ == "__main__":
    mode, location = sys.argv[1:]
    assert os.environ.get("GITHUB_ACTIONS") == "true", "CI-only"
    if mode == "baseline":
        baseline(Path(location))
    elif mode == "patch":
        patch(Path(location))
    else:
        raise SystemExit(mode)
