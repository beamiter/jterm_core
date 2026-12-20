"""Native accessibility count check in an isolated test session; not timing."""
import json
import re
import subprocess
import sys
import time
from pathlib import Path
import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib

Atspi.init()
WINDOW = sys.argv[1]
assert WINDOW.isdigit()
JTERM = len(sys.argv) > 2 and sys.argv[2] == "jterm"
APP = "jterm native find test" if JTERM else "ghostty"
OUT = Path(sys.argv[3]) if JTERM else Path("/evidence/ghostty-atspi-ready.json")
COUNT = re.compile(r"^\s*([01])\s*[/／]\s*([01])\s*$")
receipts = []


def xd(*args):
    subprocess.run(["xdotool", *args], check=True, timeout=5)


def tree():
    desktop = Atspi.get_desktop(0)
    apps = [desktop.get_child_at_index(i) for i in range(desktop.get_child_count())]
    if JTERM:
        roots = []
        for app in filter(None, apps):
            for i in range(min(app.get_child_count(), 16)):
                frame = app.get_child_at_index(i)
                if frame and frame.get_name() == "JTerm Find Native Witness":
                    roots.append(frame)
        if len(roots) != 1:
            return [
                dict(path=(), role="diagnostic", text="", name=obj.get_name())
                for obj in filter(None, apps)
            ]
    else:
        roots = [obj for obj in apps if obj and APP in obj.get_name().lower()]
        if len(roots) != 1:
            return []
    queue = [(roots[0], ())]
    sample = []
    while queue and len(sample) < 256:
        obj, path = queue.pop(0)
        role, name = obj.get_role_name(), obj.get_name() or ""
        val = ""
        if role in ("label", "search box", "entry", "text", "status bar"):
            try:
                iface = obj.get_text_iface()
                if iface and 0 < Atspi.Text.get_character_count(iface) < 256:
                    val = Atspi.Text.get_text(iface, 0, -1) or ""
            except (AttributeError, GLib.Error):
                pass
        sample.append(dict(path=path, role=role, name=name, text=val))
        for i in range(min(obj.get_child_count(), 64)):
            child = obj.get_child_at_index(i)
            if child:
                queue.append((child, (*path, i)))
    return sample


def settle(query, total, path=None):
    last = []
    deadline = time.monotonic() + 7
    while time.monotonic() < deadline:
        try:
            last = tree()
            eligible = []
            for node in last:
                if path is not None and node["path"] != path:
                    continue
                if node["role"] not in ("label", "status bar", "text"):
                    continue
                counts = {m.groups() for v in (node["name"], node["text"]) if (m := COUNT.fullmatch(v))}
                if len(counts) == 1 and int(next(iter(counts))[1]) == total:
                    eligible.append(node)
            if len(eligible) == 1 and any(
                node["text"] == query for node in last
                if node["role"] in ("search box", "entry", "text")
            ):
                result = eligible[0]
                receipts.append(dict(query=query, expected_total=total, result=result))
                OUT.write_text(json.dumps(dict(receipts=receipts, tree=last), indent=2))
                return result["path"]
        except (AttributeError, GLib.Error):
            pass
        time.sleep(0.1)
    OUT.write_text(json.dumps(dict(receipts=receipts, last_tree=last, failed_total=total), indent=2))
    print("Native AT-SPI count oracle not established:", json.dumps(last), flush=True)
    raise AssertionError(f"search count did not establish {query=} {total=}")


xd("windowfocus", "--sync", WINDOW)
exact = "archivedprobeXYZexact"
miss = "ghosttyMissingProbeNeverEmittedQXZ"
xd("type", "--delay", "10", exact)
if JTERM:
    xd("key", "Return")
path = settle(exact, 1)
xd("key", "--clearmodifiers", "ctrl+a")
xd("type", "--delay", "10", miss)
if JTERM:
    xd("key", "Return")
settle(miss, 0, path)
xd("key", "--clearmodifiers", "ctrl+a")
xd("type", "--delay", "10", exact)
if JTERM:
    xd("key", "Return")
settle(exact, 1, path)
if JTERM:
    print("JTERM_FIND_COUNT unique_to_miss_to_unique=true exact_queries=true stock_submit_reveals=true", flush=True)
else:
    print("GHOSTTY_FIND_READY unique_to_miss_to_unique=true exact_queries=true navigation_not_dispatched=true", flush=True)
