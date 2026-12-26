#!/usr/bin/env python3
"""Measure Codex file-preview bursts with the real X11 frontend and loopback CLI.

python3 scripts/native-codex-burst-smoke.py --output /tmp/burst-new \
  --codex /path/to/codex --intervals 0,5,30 --rounds 3 anvil=/path/to/anvil

Requires the sibling sidebar smoke test's Xvfb, xclip and fixture dependencies
plus libXtst. Use a fresh output directory. No text is submitted to a model.

Trials are interleaved, each starting from verified empty state or a seeded
single selection. Two 64-key checks are reported separately. An untimed
two-file guard also checks a queued merge followed by a removal. --repeat-add
also tests repeated collection, clearing and adding again. Timings include
X11 and polling. A completed copy requires exact UTF-8
text and a delayed state check. Negative assertions do not yield latency.

--sync-clear-only starts with a verified excerpt. It sends z during a
controlled synchronized redraw, then l or w once the redraw ends. These
cases have a deliberate gap and are separate from ordinary zero-gap azl.
The default holds the redraw for 45 ms after dispatch. To exercise Ember's
longer redraws, use --sync-clear-only --sync-clear-hold-ms 450.
Add --sync-clear-idle-ms 650 to pause after verifying the excerpt and
resetting the clipboard, before starting the synchronized redraw.
"""

import argparse
import ctypes as c
import importlib.util
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import time

from PIL import Image, ImageChops


def load_sidebar():
    path = Path(__file__).with_name("native-codex-sidebar-smoke.py")
    spec = importlib.util.spec_from_file_location("sidebar", path)
    module = importlib.util.module_from_spec(spec)
    previous = sys.dont_write_bytecode
    sys.dont_write_bytecode = True
    try:
        spec.loader.exec_module(module)
    finally:
        sys.dont_write_bytecode = previous
    return module


sidebar = load_sidebar()
clock = time.monotonic_ns
SENTINEL = "private-burst-sentinel"
COPY_TIMEOUT_MS = 2200
QUIET_MS = 600
EMPTY_PROBE_MS = 450
LONG_WINDOW_MS = 8000
DEFAULT_HOLD_MS = 45


def redraw_helper(output, hold_ms=DEFAULT_HOLD_MS):
    """Emit a bounded DEC 2026 pulse on the isolated fixture PTY only."""
    if not os.isatty(1):
        raise RuntimeError("The synchronized output fixture needs a PTY")
    # Allow for the driver's wakeup and dispatch, keeping abandoned pulses
    # below the native one-second watchdog even for the 450 ms regression.
    timeout_ns = max(180, min(800, 2 * hold_ms)) * 1_000_000
    parent = os.getppid()
    (output / "pulse.ready").touch()
    while parent > 1 and os.getppid() == parent:
        request = output / "pulse.request"
        if not request.exists():
            time.sleep(.008)
            continue
        token = str(int(request.read_text()))
        request.unlink()
        release = output / f"{token}.release"
        os.write(1, b"\x1b[?2026h")
        try:
            start = clock()
            (output / f"{token}.held").touch()
            while not release.exists() and clock() - start < timeout_ns:
                time.sleep(.002)
        finally:
            end = clock()
            os.write(1, b"\x1b[?2026l")
        receipt = output / f"{token}.receipt"
        receipt.write_text(json.dumps([start, end, clock()]))
        receipt.replace(output / f"{token}.done")


def clear_during_redraw(board, output, app, keys, row, hold_ms=DEFAULT_HOLD_MS, idle_ms=0):
    if idle_ms:
        before = clock()
        time.sleep(idle_ms / 1000)
        row["prior_idle_ns"] = clock() - before
    token = str(clock())
    request = output / "pulse.new"
    request.write_text(token)
    request.replace(output / "pulse.request")
    done = output / f"{token}.done"
    try:
        sidebar.wait_for((output / f"{token}.held").exists, "synchronized output", app, timeout=2)
        first, = board.send("z", 0)
        flushed = clock()
        time.sleep(hold_ms / 1000)
    finally:
        (output / f"{token}.release").touch()
    sidebar.wait_for(done.exists, "end of redraw", app, timeout=2)
    start, end, released = json.loads(done.read_text())
    if not start <= first <= flushed < end <= released:
        raise RuntimeError("Clear was not dispatched within the redraw pulse")
    if end - flushed < hold_ms * 1_000_000:
        raise RuntimeError("Redraw ended before the requested hold elapsed")
    last, = board.send(keys[1], 0)
    if last < released:
        raise RuntimeError("Export was not dispatched after the redraw pulse")
    row["redraw"] = dict(hold_ms=hold_ms, start_ns=start, clear_ns=first, flushed_ns=flushed,
                         end_ns=end, released_ns=released, export_ns=last)
    return [first, last]


class Keyboard:
    """Send individual press/release pairs. No xdotool process per keystroke."""

    def __init__(self, desktop):
        self.x = x = c.CDLL("libX11.so.6")
        self.xt = xt = c.CDLL("libXtst.so.6")
        x.XOpenDisplay.argtypes = [c.c_char_p]
        x.XOpenDisplay.restype = c.c_void_p
        x.XKeysymToKeycode.restype = c.c_ubyte
        x.XKeysymToKeycode.argtypes = [c.c_void_p, c.c_ulong]
        x.XFlush.argtypes = x.XCloseDisplay.argtypes = [c.c_void_p]
        xt.XTestFakeKeyEvent.argtypes = [c.c_void_p, c.c_uint, c.c_int, c.c_ulong]
        x.XGetSelectionOwner.argtypes = [c.c_void_p, c.c_ulong]
        x.XGetSelectionOwner.restype = c.c_ulong
        x.XInternAtom.argtypes = [c.c_void_p, c.c_char_p, c.c_int]
        x.XInternAtom.restype = c.c_ulong
        self.display = x.XOpenDisplay(desktop.env["DISPLAY"].encode())
        if not self.display:
            raise RuntimeError("Cannot connect to private Xvfb display")

        self.clipboard = x.XInternAtom(self.display, b"CLIPBOARD", 0)
        x.XGetInputFocus.argtypes = [c.c_void_p, c.POINTER(c.c_ulong), c.POINTER(c.c_int)]
        self.focus = self.focused()

    def focused(self):
        window, revert = c.c_ulong(), c.c_int()
        self.x.XGetInputFocus(self.display, c.byref(window), c.byref(revert))
        return window.value

    def owner(self):
        return self.x.XGetSelectionOwner(self.display, self.clipboard)

    def close(self):
        self.x.XCloseDisplay(self.display)

    def send(self, keys, gap):
        if self.focused() != self.focus:
            raise RuntimeError("Native window lost keyboard focus")
        codes = [self.x.XKeysymToKeycode(self.display, ord(key)) for key in keys]
        if not all(codes):
            raise RuntimeError(f"Missing X keycode in {keys!r}")
        stamps = []
        for code in codes:
            if gap and stamps:
                time.sleep(gap / 1000)
            stamps.append(clock())
            for pressed in (1, 0):
                if not self.xt.XTestFakeKeyEvent(self.display, code, pressed, 0):
                    raise RuntimeError("XTEST key injection failed")
            self.x.XFlush(self.display)
        return stamps


def field_pixels(output, field, sample="burst", *, reference_name="paste", baseline="cleared"):
    """Locate a changed field and optionally compare a sample with the reference."""
    def crop(suffix):
        with Image.open(output / f"{field}-{suffix}.png") as raw:
            w, h = raw.size
            # Bound each input to its own column, off the status bar and toasts.
            box = ((int(.725 * w), int(.72 * h), int(.90 * w), h) if field == "search" else
                   (int(.20 * w), int(.66 * h), int(.39 * w), int(.96 * h)))
            return raw.crop(box).convert("RGB")

    def delta(a, b):
        return ImageChops.difference(a, b).point(lambda v: 255 if v > 40 else 0)

    reference = crop(reference_name)
    pasted = reference.convert("L")
    # The empty field must genuinely differ, or two blank shots could pass.
    ink = delta(crop(baseline).convert("L"), pasted)
    different = 0
    if ink.getbbox():
        # Only the input line. The row below can be covered by a toast on
        # Ember or Frost while it changes from instructions to match counts.
        y = ink.getbbox()[1]
        focus = (0, y, ink.width, y + 16)
        # Exclude the blue caret in the known-good reference, never a
        # possibly misplaced cursor in the sample being checked.
        red, _, blue = reference.split()
        caret = ImageChops.subtract(blue, red).point(lambda v: 255 if v >= 65 else 0)
        ink = ImageChops.subtract(ink, caret).crop(focus)
        if sample is not None:
            mismatch = ImageChops.multiply(ink, delta(crop(sample).convert("L"), pasted).crop(focus))
            different = mismatch.histogram()[-1]
    changed = ink.histogram()[-1]
    return {"changed_pixels": changed, "different_pixels": different,
            "ok": changed > 240 and different < 4}


def distribution(values):
    if not values:
        return {"samples": 0}
    ordered = sorted(values)
    return {"samples": len(values), **{
        label: ordered[math.ceil(len(values) * q) - 1]
        for label, q in (("p50", .50), ("p95", .95), ("max", 1))
    }}


def summary(trials):
    return {
        "passed": sum(row["ok"] for row in trials), "trials": len(trials),
        "key_spacing_ms": distribution([gap for row in trials for gap in row["key_spacing_ms"]]),
        "last_key_to_owner_ms": distribution([
            row["last_key_to_owner_ms"] for row in trials if row["ok"] and "last_key_to_owner_ms" in row
        ]),
        "copy_key_to_read_ms": distribution([
            row["copy_key_to_read_ms"] for row in trials if row["ok"] and "copy_key_to_read_ms" in row
        ]),
        "last_key_to_read_ms": distribution([
            row["last_key_to_read_ms"] for row in trials if row["ok"] and "last_key_to_read_ms" in row
        ]),
        "first_key_to_read_ms": distribution([
            row["first_key_to_read_ms"] for row in trials if row["ok"] and "first_key_to_read_ms" in row
        ]),
    }


def exercise(desktop, source, page, link, vim, system, first_tab, *, intervals, rounds, short_only,
             repeat_add=False, repeat_add_only=False, sync_clear_only=False, hold_ms=DEFAULT_HOLD_MS,
             idle_ms=0):
    app, output = desktop.app, desktop.output
    board = Keyboard(desktop)
    reference = f"[{source.name}:42-45]({link})"
    body = "\n\n```rust\n" + "".join(f"fn example_{i:03}() {{}}\n" for i in range(42, 46)) + "```"
    quote, portable = reference + body, f"` {source.name}:42-45 `" + body
    rows = []

    sentinel = None

    def read():
        value = desktop.command("xclip", "-selection", "clipboard", "-out").stdout
        return SENTINEL if value == sentinel else value

    def reset_clipboard(text=SENTINEL):
        nonlocal sentinel
        sentinel = f"{SENTINEL}-{clock()}"
        subprocess.run(["xclip", "-selection", "clipboard"],
                       input=sentinel if text == SENTINEL else text,
                       text=True, env=desktop.env, check=True, stdout=subprocess.DEVNULL,
                       stderr=subprocess.DEVNULL, timeout=6)
        sidebar.wait_for(lambda: read() == text, "private clipboard sentinel", app, timeout=4)

    def idle_key(key, delay=.35):
        desktop.key(key)
        time.sleep(delay)

    def observed(initial_owner, start, timeout_ms):
        # A fresh xclip owner makes a change visible without starting a new
        # process for every poll. Include the final UTF-8 read in latency.
        deadline = start + timeout_ms * 1_000_000
        while board.owner() == initial_owner and clock() < deadline:
            time.sleep(.002)
        owner_observed = clock()
        return read(), owner_observed

    def expect(keys, expected, timeout_ms=COPY_TIMEOUT_MS):
        reset_clipboard()
        owner = board.owner()
        start = board.send(keys, 0)[-1]
        actual, _ = observed(owner, start, timeout_ms)
        if actual != expected:
            desktop.screenshot(f"control-{len(rows)}")
            raise RuntimeError(f"{keys} control expected {expected!r}, read {actual!r}")

    def seed():
        idle_key("a", .80)
        expect("l", reference)

    def source_visible(path):
        # The temporary path view, loading state and chat have no source
        # lines below row eight. Do not attribute all later keys to an
        # earlier action that stranded us outside the highlighted preview.
        x, y = first_tab
        with Image.open(path) as image:
            sample = image.crop((x, y + 145, image.width - 32, y + 335)).convert("L")
        return sum(sample.histogram()[115:]) > 260

    def trial(keys, gap, number, copied, retained, seeded=False):
        # Start each trial independently. A delayed w at the end probes the
        # actual collection, catching swallowed z/u even if l/w also vanished.
        reset_clipboard()
        board.send("z", 0)
        time.sleep(.07)
        board.send("w", 0)
        time.sleep(.15)
        if read() != SENTINEL:
            raise RuntimeError(f"Collection failed to reset before {keys}, aborting")
        if seeded:
            seed()
            reset_clipboard()
        row = {"round": number, "interval_ms": gap, "keys": keys, "seeded": seeded,
               "expect_copy": copied != SENTINEL, "expect_retained": retained}
        initial_owner = board.owner()
        if sync_clear_only:
            stamps = clear_during_redraw(board, output, app, keys, row, hold_ms, idle_ms)
        else:
            stamps = board.send(keys, gap)
        row["key_span_ms"] = round((stamps[-1] - stamps[0]) / 1e6, 3)
        row["key_spacing_ms"] = [round((b - a) / 1e6, 3) for a, b in zip(stamps, stamps[1:])]
        wait_ms = COPY_TIMEOUT_MS if copied != SENTINEL else QUIET_MS
        if number is None:
            wait_ms = LONG_WINDOW_MS
        row["window_ms"] = wait_ms
        value, owner_observed = observed(initial_owner, stamps[-1], wait_ms)
        end = clock()
        if value == copied and copied != SENTINEL:
            # In iwz the copy is the penultimate key. Reading only after
            # the sequence makes this an upper bound including the z gap.
            trigger = stamps[-2] if keys == "iwz" else stamps[-1]
            row["copy_key_to_read_ms"] = round((end - trigger) / 1e6, 3)
            row["last_key_to_owner_ms"] = round((owner_observed - stamps[-1]) / 1e6, 3)
            row["last_key_to_read_ms"] = round((end - stamps[-1]) / 1e6, 3)
            row["first_key_to_read_ms"] = round((end - stamps[0]) / 1e6, 3)
        row["copy_ok"] = value == copied
        if value != copied:
            row["unexpected_copy"] = value[:500]
        time.sleep(.08)
        row["stable"] = read() == copied
        reset_clipboard()
        owner = board.owner()
        start, = board.send("w", 0)
        probe, _ = observed(owner, start, COPY_TIMEOUT_MS if retained else EMPTY_PROBE_MS)
        # A path overlay that swallowed every key can look like a successful
        # clear. Require the source to be visible for all silent probes too.
        visible = True
        if probe == SENTINEL or not row["copy_ok"] or not row["stable"]:
            visible = source_visible(desktop.screenshot("state"))
            if not visible:
                time.sleep(.8)
                visible = source_visible(desktop.screenshot("state"))
            probe = read()
        row["source_lost"] = not visible
        row["state_ok"] = probe == (quote if retained else SENTINEL)
        if not row["state_ok"]:
            row["unexpected_probe"] = probe[:500]
        row["ok"] = row["copy_ok"] and row["stable"] and row["state_ok"] and visible
        if number:
            rows.append(row)
        path = "trials.jsonl" if number else "long.jsonl"
        with (output / path).open("a") as stream:
            print(json.dumps(row, ensure_ascii=False), file=stream)
        if not row["ok"]:
            spacing = "sync" if sync_clear_only else f"gap={gap}ms"
            print(output.name, f"round={number} {spacing} {keys} failed", flush=True)
            failure = desktop.screenshot(f"failure-{len(rows)}-{keys}")
            if not source_visible(failure):
                # The failed trial is already recorded. Reset the fixture
                # once, then prove the selection is usable before continuing.
                idle_key("Escape", .45)
                sidebar.wait_for(lambda: source_visible(desktop.screenshot("recovery")),
                                 f"source preview after {keys}", app, timeout=3)
                seed()
        return row

    try:
        sidebar.wait_for(lambda: source_visible(desktop.screenshot("source-ready")),
                         "visible Rust lines", app, timeout=6)
        seed()
        cases = [
            ("a0", portable, True, False), ("azl", SENTINEL, False, False),
            ("aw", quote, True, False), ("aau", SENTINEL, False, False),
            ("al", reference, True, False), ("azw", SENTINEL, False, False),
            ("azaa", SENTINEL, True, False), ("aaw", quote, True, False),
            ("iwz", quote, False, True), ("izw", SENTINEL, False, True),
        ]
        if sync_clear_only:
            cases = [("zl", SENTINEL, False, True), ("zw", SENTINEL, False, True)]
            intervals = [None]  # No nominal key interval. Use the measured gap.
        for number in range(1, rounds + 1):
            for index, gap in enumerate(intervals):
                offset = (number - 1 + index) % len(cases)
                for keys, copy, retained, seeded in cases[offset:] + cases[:offset]:
                    trial(keys, gap, number, copy, retained, seeded)
        # Exercise both a final export and a final clear behind a long run
        # of read-only checks. Do not pool these into the short-burst timings.
        long = []
        if intervals and not short_only:
            long.append(trial("a" + "i" * 62 + "0", 0, None, portable, True))
            long.append(trial("a" + "i" * 61 + "zw", 0, None, SENTINEL, False))
        if repeat_add or repeat_add_only:
            for _ in range(rounds if repeat_add_only else 1):
                long.append(trial("a" * 63 + "0", 0, None, portable, True))
                long.append(trial("a" * 30 + "z" + "a" * 32 + "w", 0, None, quote, True))
                # Re-adding the same source can hide a lost clear. Check a
                # second sequence where clearing is visible to both probes.
                long.append(trial("a" * 62 + "zw", 0, None, SENTINEL, False))
        result = {
            **summary(rows),
            "long_64": summary(long),
            "copy_timeout_ms": COPY_TIMEOUT_MS,
            "long_window_ms": LONG_WINDOW_MS,
            "quiet_ms": QUIET_MS,
            "empty_probe_ms": EMPTY_PROBE_MS,
            "copy_after_add": summary([r for r in rows if not r["seeded"] and r["expect_copy"]]),
            "copy_local": summary([r for r in rows if r["seeded"] and r["expect_copy"]]),
            "intervals": {gap: summary([r for r in rows if r["interval_ms"] == gap]) for gap in intervals},
            "sequences": {key: summary([r for r in rows if r["keys"] == key]) for key, *_ in cases},
        }
        (output / "burst.json").write_text(json.dumps(result, indent=2) + "\n")
        print(output.name, json.dumps(summary(long if repeat_add_only else rows)), flush=True)
        if short_only or repeat_add_only:
            if (vim.exists() or system.exists() or result["passed"] != result["trials"]
                    or not all(r["ok"] for r in long)):
                raise RuntimeError("Burst failed, see trials.jsonl or long.jsonl")
            return {"burst": result}

        # Keep a live second slot next to a stale first slot.
        idle_key("z")
        seed()
        idle_key("Escape", .55)
        _, second = sidebar.wait_for(lambda: sidebar.file_links(desktop, "collection-links"),
                                     "second file link", app)
        desktop.click(*second)

        def second_tab():
            point = sidebar.active_file_tab(desktop, "burst-second")
            return point and point[0] > first_tab[0] + 60

        sidebar.wait_for(second_tab, "active second file tab", app, timeout=6)
        # The active tab may render one frame before the TSX highlight.
        time.sleep(.65)
        page_portable = f"` {page.name}:1 `\n\n```tsx\n{page.read_text()}```"
        # Untimed guard, separate from both historical latency samples. The
        # two files must stay separate. If u beats a, slot 1 will be TSX.
        # If u disappears, the follow-up bundle will contain both files.
        expect("a" + "i" * 60 + "9u1", portable, LONG_WINDOW_MS)
        expect("w", quote)
        result["queued_merge_fifo"] = True
        expect("a2", page_portable, LONG_WINDOW_MS)
        original = source.read_text()
        changed = original.replace("fn example_042()", "fn changed_042()")
        source.write_text(changed)
        expect("9iwl01", SENTINEL, QUIET_MS)
        expect("2", page_portable)
        # A rejected merge must preserve even the stale slot. Do not Add
        # again before checking the original two links in insertion order.
        source.write_text(original)
        expect("l", reference + f"\n[{page.name}:1]({page}#L1)")
        source.write_text(changed)
        result["stale_protected"] = True
        result["input"] = {}
        # Exercise input while both a stale and a live slot are present.
        for field, shortcuts in (("search", ["F3"]), ("composer", ["Escape", "ctrl+x", "c"])):
            for shortcut in shortcuts:
                idle_key(shortcut)

            def changed_frame(previous, current, minimum):
                # An X11 window can still present its pre-key frame after a
                # fixed delay. Wait for visible input before sending another
                # key. Do not retry the key or include this in latency.
                def changed():
                    desktop.screenshot(field + "-" + current)
                    change = field_pixels(output, field, sample=None,
                                          reference_name=current, baseline=previous)
                    return change["changed_pixels"] >= minimum

                sidebar.wait_for(changed, f"{field} {current} frame", app, timeout=5)

            digits = sidebar.COLLECTION_DIGITS
            desktop.screenshot(field + "-start")
            reset_clipboard()
            board.send(digits, 0)
            time.sleep(1.2)
            changed_frame("start", "burst", 241)
            if read() != SENTINEL:
                raise RuntimeError(f"Typing digits in {field} triggered copy")
            # Negative controls must differ from the pasted reference even
            # when only one digit is missing or the last digit is wrong.
            idle_key("BackSpace", .6)
            changed_frame("burst", "missing", 4)
            board.send("7", 0)
            time.sleep(.6)
            changed_frame("missing", "wrong", 4)
            desktop.command("xdotool", "key", "--repeat", str(len(digits)), "--delay", "65", "BackSpace")
            time.sleep(.6)
            changed_frame("wrong", "cleared", 241)
            reset_clipboard(digits)
            idle_key("ctrl+shift+v", 1.2)
            changed_frame("cleared", "paste", 241)
            pixels = field_pixels(output, field)
            for control in ("missing", "wrong"):
                negative = field_pixels(output, field, control)
                pixels[control + "_different_pixels"] = negative["different_pixels"]
                pixels["ok"] &= not negative["ok"]
            result["input"][field] = pixels
        (output / "burst.json").write_text(json.dumps(result, indent=2) + "\n")
        if not all(check["ok"] for check in result["input"].values()):
            raise RuntimeError("Digits differed from pasted text, see field screenshots and burst.json")
        if vim.exists() or system.exists():
            raise RuntimeError("Burst launched an editor or viewer")
        if result["passed"] != result["trials"] or not all(r["ok"] for r in long):
            raise RuntimeError("Burst failed, see trials.jsonl and long.jsonl")
        return {"burst": result}
    finally:
        board.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--intervals", default="0,5,30", help="comma-separated key spacings in milliseconds")
    parser.add_argument("--rounds", type=int, default=3)
    scope = parser.add_mutually_exclusive_group()
    scope.add_argument("--short-only", action="store_true",
                       help="skip 64-key sequences and stale/input checks for a quick comparison")
    scope.add_argument("--guards-only", action="store_true",
                       help="only exercise stale file and search/composer input controls")
    scope.add_argument("--repeat-add", action="store_true",
                       help="include three extra 64-key sequences with repeated collection")
    scope.add_argument("--repeat-add-only", action="store_true",
                       help="run just the three repeated-collection sequences per round")
    scope.add_argument("--sync-clear-only", action="store_true",
                       help="clear a verified excerpt during a synchronized redraw, then probe l and w")
    parser.add_argument("--sync-clear-hold-ms", type=int, metavar="MS",
                        help="hold the redraw after z for 1–500 ms (default 45, requires --sync-clear-only)")
    parser.add_argument("--sync-clear-idle-ms", type=int, metavar="MS",
                        help="pause before opening the redraw for 0–1000 ms (default 0, requires --sync-clear-only)")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--codex", type=Path)
    parser.add_argument("--responses-fixture", type=Path)
    parser.add_argument("--mode", choices=("block", "chat", "unified", "vte"))
    parser.add_argument("--ember-renderer", choices=("wgpu", "glow"))
    parser.add_argument("frontends", nargs="+", metavar="NAME=PATH")
    options = parser.parse_args()
    if options.sync_clear_hold_ms is not None:
        if not options.sync_clear_only or not 1 <= options.sync_clear_hold_ms <= 500:
            parser.error("--sync-clear-hold-ms requires --sync-clear-only and a value from 1 to 500")
    if options.sync_clear_idle_ms is not None:
        if not options.sync_clear_only or not 0 <= options.sync_clear_idle_ms <= 1000:
            parser.error("--sync-clear-idle-ms requires --sync-clear-only and a value from 0 to 1000")
    hold_ms = options.sync_clear_hold_ms or DEFAULT_HOLD_MS
    try:
        intervals = list(map(int, options.intervals.split(",")))
    except ValueError:
        parser.error("--intervals must contain integers")
    if options.rounds < 1 or min(intervals) < 0 or len(set(intervals)) != len(intervals):
        parser.error("provide positive rounds and distinct non-negative intervals")

    if options.guards_only or options.repeat_add_only:
        intervals = []

    def check(*args):
        return exercise(*args, intervals=intervals, rounds=options.rounds,
                        short_only=options.short_only or options.sync_clear_only,
                        repeat_add=options.repeat_add, repeat_add_only=options.repeat_add_only,
                        sync_clear_only=options.sync_clear_only, hold_ms=hold_ms,
                        idle_ms=options.sync_clear_idle_ms or 0)

    sidebar.check_collection = check
    # Preserve these options while starting a private Xvfb. The sidebar smoke
    # handles fixture lifetime, CLI version, binary hashes and cleanup.
    if not os.environ.get("JTERM_PRIVATE_CLIPBOARD_TEST"):
        env = os.environ.copy()
        for key in ("WAYLAND_DISPLAY", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS"):
            env.pop(key, None)
        env["JTERM_PRIVATE_CLIPBOARD_TEST"] = "1"
        return subprocess.call(["xvfb-run", "-a", "-s", "-screen 0 1700x1100x24",
                                "dbus-run-session", "--", sys.executable, *sys.argv], env=env)
    sys.argv = [sys.argv[0], "--collection", "--output", str(options.output)]
    for name in ("codex", "responses_fixture", "mode", "ember_renderer"):
        value = getattr(options, name)
        if value is not None:
            sys.argv.extend(["--" + name.replace("_", "-"), str(value)])
    sys.argv.extend(options.frontends)
    helper = None
    if options.sync_clear_only:
        # The sidebar appends the private output directory to this command.
        helper = [sys.executable, str(Path(__file__).resolve()), "--redraw-helper", str(hold_ms)]
    return sidebar.main(collection_helper=helper)


if __name__ == "__main__":
    if len(sys.argv) in (3, 4) and sys.argv[1] == "--redraw-helper":
        redraw_helper(Path(sys.argv[-1]), int(sys.argv[2]) if len(sys.argv) == 4 else DEFAULT_HOLD_MS)
        sys.exit(0)
    sys.exit(main())
