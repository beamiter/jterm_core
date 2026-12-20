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


def tree(refs=None):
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
        if refs is not None:
            refs[path] = obj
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


def calibrate(query, total, path, phase):
    refs = {}
    baseline = {node["path"]: node for node in tree(refs)}
    entries = [
        node["path"] for node in baseline.values()
        if node["role"] in ("search box", "entry", "text") and node["text"] == query
    ]
    assert len(entries) == 1 and path in refs, (entries, path)
    entry_path = entries[0]
    entry_iface = refs[entry_path].get_text_iface()
    count_object = refs[path]
    count_iface = count_object.get_text_iface()
    # Choose the field once from the proven actual control. Some labels expose
    # accessible name; others expose current text through the Text interface.
    use_text = bool(COUNT.fullmatch(baseline[path]["text"]))
    if use_text:
        assert count_iface
    else:
        assert COUNT.fullmatch(baseline[path]["name"])

    full, cached = [], []
    for index in range(32):
        methods = ["full", "cached"] if index % 2 == 0 else ["cached", "full"]
        for mode in methods:
            start = time.monotonic_ns()
            if mode == "full":
                sample = {node["path"]: node for node in tree()}
                present_count = sample[path]["text" if use_text else "name"]
                present_query = sample[entry_path]["text"]
            else:
                present_count = (Atspi.Text.get_text(count_iface, 0, -1) if use_text
                                 else count_object.get_name())
                present_query = Atspi.Text.get_text(entry_iface, 0, -1)
            measured = (time.monotonic_ns() - start) / 1000
            m = COUNT.fullmatch(present_count or "")
            assert m and int(m.group(2)) == total and present_query == query, (
                mode, present_count, present_query, query)
            (full if mode == "full" else cached).append(measured)
    for mode, times in (("full", full), ("cached", cached)):
        times.sort()
        print("NATIVE_FIND_ATSPI_CAL", json.dumps(dict(
            app="jterm" if JTERM else "ghostty", phase=phase, method=mode, checks=len(times),
            p50_us=round(times[15], 3), p95_us=round(times[30], 3),
            max_us=round(times[-1], 3), sample_us=times)), flush=True)


def positive_count_pilot(exact, count_path):
    refs = {}
    state = {node["path"]: node for node in tree(refs)}
    entries = [path for path, node in state.items()
               if node["role"] in ("search box", "entry", "text") and node["text"] == exact]
    assert len(entries) == 1
    query_object = refs[entries[0]].get_text_iface()
    result = refs[count_path]
    as_text = bool(COUNT.fullmatch(state[count_path]["text"]))
    result_text = result.get_text_iface()
    empty = exact + "q"  # exact synthetic string is unique; its longer suffix does not exist.
    methods = "explicit-submit-reveals" if JTERM else "query-ready-before-navigation"

    def observe(query, total):
        deadline = time.monotonic() + 5
        checks = 0
        while time.monotonic() < deadline:
            checks += 1
            text = Atspi.Text.get_text(query_object, 0, -1)
            label = (Atspi.Text.get_text(result_text, 0, -1)
                     if as_text else result.get_name())
            count = COUNT.fullmatch(label or "")
            if text == query and count and int(count.group(2)) == total:
                return time.monotonic_ns(), checks
            time.sleep(.002)
        raise AssertionError(("count did not settle", methods, query, total))

    times_us = []
    for i in range(32):
        xd("key", "--delay", "0", "q", *(["Return"] if JTERM else []))
        observe(empty, 0)
        start = time.monotonic_ns()
        xd("key", "--delay", "0", "BackSpace", *(["Return"] if JTERM else []))
        observed, checks = observe(exact, 1)
        sample_us = (observed - start) / 1000
        times_us.append(sample_us)
        print("FIND_POSITIVE_COUNT_SAMPLE", json.dumps(dict(
            client="jterm" if JTERM else "ghostty", method=methods,
            index=i, query=exact, sample_us=sample_us, polls=checks)), flush=True)
    ordered = sorted(times_us)
    print("FIND_POSITIVE_COUNT_PILOT", json.dumps(dict(
        client="jterm" if JTERM else "ghostty", method=methods,
        samples=len(times_us), p50_us=ordered[15], p95_us=ordered[30],
        scope="dispatch plus actual count observer; not paint or engine timing")), flush=True)



def alternating_paint():
    from PIL import ImageGrab
    import os

    first = "archivedprobeXYZexact"
    second = "secondArchivedMarkerXYZ"
    colors = {first: (203, 54, 89), second: (244, 146, 20)}
    selected = (61, 229, 128)
    evidence = OUT.parent

    def inspect(expected, unshown, ghost_highlight=False):
        picture = ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB")
        # Terminal marker is at the start of the row. The controls/window are
        # right-aligned, so crop to the left 380 px for stable witness geometry.
        width, height = picture.size
        data = list(picture.crop((0, 0, min(380, width), height)).getdata())
        stride = min(380, width)

        def hits(rgb):
            return [i // stride for i, pixel in enumerate(data)
                    if max(abs(x-y) for x, y in zip(pixel, rgb)) <= 5]

        seen, away = hits(colors[expected]), hits(colors[unshown])
        green = hits(selected) if ghost_highlight else []
        return picture, seen, away, green

    def show(query, other, index):
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            img, seen, away, green = inspect(query, other, not JTERM)
            same_row = bool(seen and green and min(max(seen), max(green)) >= max(min(seen), min(green)))
            if len(seen) >= 250 and not away and (JTERM or (len(green) >= 30 and same_row)):
                img.save(evidence / f"alternating-{index:02d}.png")
                return len(seen)
            time.sleep(.03)
        img.save(evidence / f"alternating-{index:02d}-unexpected.png")
        raise AssertionError((query, len(seen), len(away), len(green)))

    path = settle(first, 1)
    show(first, second, 0)
    prior = first
    refs = {}
    initial = {node["path"]: node for node in tree(refs)}
    entries = [p for p, n in initial.items() if n["role"] in
               ("search box", "entry", "text") and n["text"] == first]
    assert len(entries) == 1 and path in refs
    entry_iface = refs[entries[0]].get_text_iface()
    count_object = refs[path]
    count_iface = count_object.get_text_iface()
    use_text = bool(COUNT.fullmatch(initial[path]["text"]))

    def ready_count(query):
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            current = Atspi.Text.get_text(entry_iface, 0, -1)
            raw = (Atspi.Text.get_text(count_iface, 0, -1) if use_text
                   else count_object.get_name())
            value = COUNT.fullmatch(raw or "")
            if current == query and value and value.group(2) == "1":
                return time.monotonic_ns()
            time.sleep(.001)
        raise AssertionError(("cached native positive count unavailable", query))

    observer = subprocess.Popen(
        [os.environ["JTERM_FIND_SAMPLE_BIN"], WINDOW, "watch", "jterm" if JTERM else "ghostty"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
    samples = []
    total_samples = []
    for i, query in enumerate((second, first) * 16, 1):
        xd("key", "--clearmodifiers", "ctrl+a")
        xd("type", "--delay", "5", "unmatchedWarmWitnessQZX")
        if JTERM:
            xd("key", "Return")
        settle("unmatchedWarmWitnessQZX", 0, path)
        _, old, new, _ = inspect(prior, query)
        assert len(old) >= 250 and not new, (prior, query, len(old), len(new))
        xd("key", "--clearmodifiers", "ctrl+a")
        import select
        observer.stdin.write("b\n" if query == second else "a\n")
        observer.stdin.flush()
        input_start = time.monotonic_ns()
        xd("type", "--delay", "0", query)
        observed_ready = ready_count(query) if not JTERM else None
        start = time.monotonic_ns()
        xd("key", "--delay", "0", "Return")
        ready, _, _ = select.select([observer.stdout], [], [], 6)
        assert ready, (query, "capture pipe timeout")
        row = observer.stdout.readline().strip()
        assert row, (query, observer.poll())
        seen_at, polls, count, highlight, overlap = map(int, row.split())
        elapsed = (seen_at - start) / 1000
        assert elapsed > 0 and count >= 250 and (JTERM or (highlight >= 30 and overlap >= 2))
        settle(query, 1, path)
        if i in (1, 2, 31, 32):
            show(query, prior, i)
        samples.append(elapsed)
        total_us = (seen_at - input_start) / 1000
        total_samples.append(total_us)
        print("FIND_ALTERNATING_PAINT", json.dumps(dict(
            client="jterm" if JTERM else "ghostty", index=i, query=query,
            visible_new_pixels=count, prior_absent=True, sample_us=elapsed,
            polls=polls, includes_search=JTERM, input_to_paint_us=total_us,
            input_to_cached_ready_us=None if observed_ready is None else
                (observed_ready - input_start) / 1000)), flush=True)
        prior = query
    observer.stdin.close()
    assert observer.wait(timeout=4) == 0
    samples.sort()
    assert len(samples) == 32
    print("FIND_ENTER_TO_PAINT", json.dumps(dict(
        client="jterm" if JTERM else "ghostty", samples=len(samples),
        p50_us=samples[15], p95_us=samples[30], includes_search=JTERM,
        scope="dispatch to selected virtual X11 frame; includes readback")), flush=True)
    total_samples.sort()
    assert len(total_samples) == 32
    print("FIND_INPUT_TO_SELECTED_PAINT", json.dumps(dict(
        client="jterm" if JTERM else "ghostty", samples=len(total_samples),
        p50_us=total_samples[15], p95_us=total_samples[30],
        scope="type exact query to correct selected virtual X11 frame; client's native submit workflow and readback included")),
        flush=True)


if "cold" in sys.argv:
    import select
    import os
    assert JTERM
    exact = "archivedprobeXYZexact"
    evidence = OUT.parent
    observer = subprocess.Popen(
        [os.environ["JTERM_FIND_SAMPLE_BIN"], WINDOW, "watch", "jterm"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
    observer.stdin.write("a\n")
    observer.stdin.flush()
    start = time.monotonic_ns()
    xd("type", "--delay", "0", exact)
    submit = time.monotonic_ns()
    xd("key", "--delay", "0", "Return")
    ready, _, _ = select.select([observer.stdout], [], [], 6)
    assert ready, "timeout on first paint"
    seen_at, polls, count, _, _ = map(int, observer.stdout.readline().strip().split())
    assert seen_at > submit and count >= 250
    settle(exact, 1)
    observer.stdin.close()
    assert observer.wait(timeout=4) == 0
    result=dict(input_to_paint_us=(seen_at-start)/1000,enter_to_paint_us=(seen_at-submit)/1000,
                polls=polls,visible_archived_pixels=count,
                input_started_ns=start,submit_dispatched_ns=submit,observed_pixel_ns=seen_at)
    (evidence/"cold-time.json").write_text(json.dumps(result))
    print("FIND_COLD_SAMPLE",json.dumps(result),flush=True)
    sys.exit(0)

if "alternate" in sys.argv:
    if not JTERM:
        OUT = Path("/evidence/ghostty-atspi-alternate.json")
    alternating_paint()
    sys.exit(0)

xd("windowfocus", "--sync", WINDOW)
exact = "archivedprobeXYZexact"
miss = "ghosttyMissingProbeNeverEmittedQXZ"
xd("type", "--delay", "10", exact)
if JTERM:
    xd("key", "Return")
path = settle(exact, 1)
calibrate(exact, 1, path, "first_hit")
xd("key", "--clearmodifiers", "ctrl+a")
xd("type", "--delay", "10", miss)
if JTERM:
    xd("key", "Return")
settle(miss, 0, path)
calibrate(miss, 0, path, "miss")
xd("key", "--clearmodifiers", "ctrl+a")
xd("type", "--delay", "10", exact)
if JTERM:
    xd("key", "Return")
settle(exact, 1, path)
positive_count_pilot(exact, path)
if JTERM:
    print("JTERM_FIND_COUNT unique_to_miss_to_unique=true exact_queries=true stock_submit_reveals=true", flush=True)
else:
    print("GHOSTTY_FIND_READY unique_to_miss_to_unique=true exact_queries=true navigation_not_dispatched=true", flush=True)
