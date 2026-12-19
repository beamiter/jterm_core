"""Apply the punctuation arm and minimal lock path to the pinned temporary engine."""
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
    s = s[:lo] + func.replace(before, before + ARM) + s[hi:]
    # Mirror the current encoder's lock guard: a legacy printable press
    # must not discard delivered lock metadata.
    old_guard = "        if event == KittyEventType::Press {\n"
    assert s.count(old_guard) == 1
    s = s.replace(old_guard, """        if event == KittyEventType::Press
            && !locks.caps_lock
            && !locks.num_lock
        {
""")
    path.write_text(s)
    keyboard = root / "crates/jterm_gtk_view/src/keyboard.rs"
    assert git(root, "hash-object", keyboard) == "d27ae4ab1a9833b7ff4d11ebfc4777af096e6725"
    k = keyboard.read_text()
    old_locks = """    if flags & KITTY_REPORT_ALL_KEYS == 0 {
        return KeyboardLocks::default();
    }
"""
    assert k.count(old_locks) == 1
    keyboard.write_text(k.replace(old_locks, old_locks.replace("flags & KITTY_REPORT_ALL_KEYS", "flags")))
    pane = root / "crates/jterm_gtk_view/src/pane.rs"
    assert git(root, "hash-object", pane) == "ebb0ddd2e516178ccbbfa0e802b9e8cafb9fb85c"
    p = pane.read_text()
    old_route = "            && flags & !u16::from(KITTY_DISAMBIGUATE) != 0\n"
    assert p.count(old_route) == 1
    # In this probe admit only the omitted disambiguation-only Caps Lock
    # case; don't port unrelated event, composition or focus changes.
    pane.write_text(p.replace(old_route, """            && (flags & !u16::from(KITTY_DISAMBIGUATE) != 0
                || (flags == u16::from(KITTY_DISAMBIGUATE)
                    && state.contains(gdk::ModifierType::LOCK_MASK)))
"""))
    paths = [path, keyboard, pane]
    assert git(root, "diff", "--name-only").splitlines() == [str(p.relative_to(root)) for p in paths]
    (evidence / "encoder-only.diff").write_text(git(root, "diff") + "\n")
    (evidence / "patched-encoder.sha256").write_text("".join(
        f"{hashlib.sha256(item.read_bytes()).hexdigest()}  {item}\n" for item in paths
    ))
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
