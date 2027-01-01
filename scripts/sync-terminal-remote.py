#!/usr/bin/env python3
"""Ship one terminal protocol and one native adapter to independently pinned repos."""
import argparse
from pathlib import Path

core = Path(__file__).resolve().parents[1]
source = core / "adapters" / "terminal_remote"
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--check", action="store_true")
parser.add_argument("--root", type=Path, default=core.parent)
args = parser.parse_args()
stale = []
for app in ("anvil", "forge", "ember", "frost", "aether", "jwm"):
    dest = args.root / app
    if not (dest / "README.md").is_file():
        raise SystemExit(f"missing sibling {app} in {args.root}")
    for path in sorted(source.glob("*.rs")):
        if app == "jwm" and path.name != "wire.rs":
            continue
        if path.name in ("gtk.rs", "cards.rs") and app not in ("anvil", "forge"):
            continue
        rel = "src/remote/relay/terminal" if app == "jwm" else "vendor/terminal_remote"
        target = dest / rel / path.name
        data = (b"// Synced from jterm_core/adapters/terminal_remote by scripts/sync-terminal-remote.py.\n"
                + path.read_bytes())
        if target.is_file() and target.read_bytes() == data:
            continue
        if args.check:
            stale.append(str(target))
        else:
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
if stale:
    raise SystemExit("out of sync\n" + "\n".join(stale))
