#!/usr/bin/env python3
"""Exercise physical phone scrollback on isolated Linux PTYs through a loopback relay."""

import argparse
from contextlib import ExitStack
import os
from pathlib import Path
import re
import runpy
import select
import shlex
import subprocess
import sys
import tempfile
import time
import tty
from types import SimpleNamespace

SELF = Path(__file__).resolve()
BASE = 436
EXTRA = 64
BURST = 1536


def fixture(folder):
    """Output arrives from the PTY, independently of any phone operation."""
    tty.setraw(0)

    def send(text):
        data = text.encode()
        while data:
            data = data[os.write(1, data):]

    def rows(start, count):
        for n in range(start, start + count):
            send(f"\033[31;1mHL{n:04d} 中文\033[0m e\u0301👩‍💻"
                 "\033[8mHIDDEN_SECRET\033[0m"
                 "\033]8;;https://private.invalid\007!\033]8;;\007\r\n")

    def cursor_mode(enabled):
        # Small, spaced writes can fill the event queue even with a few
        # hundred bytes. The final mode change may still be in the PTY.
        for n in range(12):
            send(f"\r\n分段输出 {n}")
            time.sleep(.035)
        send("\033[?1h" if enabled else "\033[?1l")

    def background():
        # More than both the PTY publication queue and the desktop's
        # scrollback. No frame or page requests should be needed to finish.
        for _ in range(64):
            send("\r\n后台继续执行 " * 1024)
        send("\r\n后台完成")

    def switch(alternate):
        # A trailing burst makes the PTY reader consume the switch, without
        # changing any cells or waiting for the UI to paint it.
        change = "\033[?1049h\033[2J\033[H备用缓冲" if alternate else "\033[?1049l"
        # Frost batches output up to 128 KiB. Cross that boundary before
        # signalling the test so it never assumes future PTY bytes are known.
        burst = 65536 if folder.name == "frost" else 8192
        send(change + "\033[0m" * burst)

    send("\033[2J\033[H")
    if folder.name in ("ember", "frost"):
        # Fill the native ring. A reread during output must keep the same
        # continuation even when prefix eviction changes the in-memory index.
        send("warmup\r\n" * 12000)
    rows(0, BASE)
    send("初始完成")
    (folder / "ready").touch()
    events = {
        "append": lambda: (send("\r\n"), rows(BASE, EXTRA), send("追加完成")),
        "burst": lambda: (send("\r\n"), rows(BASE + EXTRA, BURST), send("突发完成")),
        "background": background,
        "queued-alt": lambda: switch(True),
        "queued-main": lambda: switch(False),
        "confirm-application": lambda: send("\033[?1h\033[6n"),
        "confirm-normal": lambda: send("\033[?1l\033[6n"),
        "alternate": lambda: send("\033[?1049h\033[2J\033[H备用缓冲"),
        "primary": lambda: send("\033[?1049l"),
        "clear": lambda: send("\033[3J\033[2J\033[H已清空"),
        "refill": lambda: (send("\r\n"), rows(0, BASE), send("即将退出")),
        "application": lambda: cursor_mode(True),
        "normal": lambda: cursor_mode(False),
    }
    with (folder / "received").open("xb", buffering=0) as log:
        while True:
            if (folder / "exit").exists():
                send("\r\n会话结束\r\n")
                (folder / "exit-done").touch()
                return
            for name, run in events.items():
                flag = folder / name
                if flag.exists():
                    flag.unlink()
                    run()
                    (folder / (name + "-done")).touch()
            if select.select([0], [], [], .025)[0]:
                data = os.read(0, 4096)
                if not data:
                    return
                log.write(data)


def numbered(rows):
    ids = []
    for row in rows:
        text = "".join(run[0] for run in row)
        match = re.search(r"HL(\d{4}) 中文", text)
        if match:
            fg, _, flags = next(run[1:] for run in row if "HL" in run[0])
            assert fg == 1 and flags & 1
            assert "e\u0301👩‍💻" in text
            ids.append(int(match[1]))
    return ids


def page(sm, client, app, request, key):
    def read():
        packet = client.post("history", dict(request, cursor=key))
        if packet["status"] == "busy":
            return None
        assert packet["status"] == "history", (app, packet["status"])
        assert 0 < len(packet["rows"]) <= 96 and client.body_size <= 512 * 1024
        assert packet["cursor"] != key
        assert "HIDDEN_SECRET" not in str(packet) and "private.invalid" not in str(packet)
        assert all(not run[3] & 16 for row in packet["rows"] for run in row)
        return packet
    return sm.eventually(read, f"{app} older rows")


def collect(sm, client, app, frame, needed=None):
    """Reconstruct a short transcript and keep the issued keys for eviction tests."""
    request = dict(client.target, generation=frame["generation"])
    cursor = frame.get("history_cursor", "")
    rows = list(frame["rows"])
    clipped = frame["clipped"]
    keys = []
    while cursor and (needed is None or len(numbered(rows)) < needed):
        assert cursor not in keys and len(keys) < 32, (app, "invalid continuation")
        keys.append(cursor)
        packet = page(sm, client, app, request, cursor)
        rows[:0] = packet["rows"]
        cursor = packet["cursor"]
        clipped |= packet["clipped"]
    return numbered(rows), clipped, request, keys


def check(sm, h, client, machine, pane, pause=False):
    app = pane["app"]
    folder = h.path / machine / app
    live = client.choose(machine, pane, lambda f: "初始完成" in sm.text(f))
    cursor = live["history_cursor"]
    assert cursor and not live["alternate"] and live["writable"]
    request = dict(client.target, generation=live["generation"])
    rows = list(live["rows"])
    sizes = []

    def fetch(key):
        return page(sm, client, app, request, key)

    first = fetch(cursor)
    # A conditional poll canceled by a swipe can arrive after the first
    # page. It must leave the walk and the write lock intact.
    late = client.post("frame", dict(client.target, delta=True, known=live["revision"]))
    assert late["status"] == "busy"
    (folder / "append").touch()
    sm.eventually((folder / "append-done").exists, f"{app} background output")
    if pause:
        # Keep the pairing alive without reading a frame. Both the temporary
        # GTK observer and the gateway's live write lease can now expire.
        for _ in range(3):
            time.sleep(3)
            client.catalog()
    elif app in ("ember", "frost"):
        # Allow the owner to consume the newly written PTY bytes.
        time.sleep(.25)
    assert fetch(cursor) == first, (app, "unstable continuation after append")
    client.post("input", client.packet({"kind": "key", "key": "enter"}), expected=409)
    while cursor and len(numbered(rows)) < BASE:
        packet = fetch(cursor)
        rows[:0] = packet["rows"]
        sizes.append(len(packet["rows"]))
        assert len(rows) < 1024
        cursor = packet["cursor"]
    assert numbered(rows) == list(range(BASE)), (app, sizes)
    assert len(sizes) >= 3

    # Explicitly resume from a fresh full frame.
    def resume():
        reply = client.post("frame", dict(client.target, delta=True, known=""))
        if reply["status"] == "busy":  # An idle GTK observer needs its next publication.
            return None
        assert reply["status"] == "frame", (app, reply["status"])
        return reply["frame"]

    current = sm.eventually(resume, f"{app} full frame after review")
    if "追加完成" not in sm.text(current):
        current = client.choose(machine, pane, lambda f: "追加完成" in sm.text(f))
        request = dict(client.target, generation=current["generation"])
    client.frame = current
    assert numbered(current["rows"])[-1] == BASE + EXTRA - 1
    assert (folder / "received").read_bytes() == b""
    (folder / "alternate").touch()
    sm.eventually(lambda: client.echoed("备用缓冲"), f"{app} alternate screen")
    assert client.frame["alternate"] and client.frame["history"] == 0
    assert not client.frame.get("history_cursor")
    previous = dict(request, cursor=current["history_cursor"])
    assert client.post("history", previous)["status"] == "expired"
    (folder / "primary").touch()
    sm.eventually(lambda: client.echoed("追加完成"), f"{app} restored primary screen")
    assert client.frame.get("history_cursor")
    restored = client.choose(machine, pane)
    client.post("history", previous, expected=409)
    fresh = dict(client.target, generation=restored["generation"], cursor=restored["history_cursor"])
    (folder / "clear").touch()
    sm.eventually((folder / "clear-done").exists, f"{app} clear")
    sm.eventually(lambda: client.post("history", fresh)["status"] == "expired",
                  f"{app} retired history cursor")
    cleared = client.choose(machine, pane, lambda f: "已清空" in sm.text(f))
    assert not cleared.get("history_cursor")
    assert (folder / "received").read_bytes() == b""
    print(f"ok  {machine}/{app}   {BASE} rows   older pages {sizes}   "
          f"+{EXTRA} during review   alternate and input isolation", flush=True)


def check_queued_switch(sm, folder, client, host, pane):
    """Reject keys across screens, but encode them in the current mode on the same screen."""
    for alternate in (True, False) * 4:
        assert client.frame["alternate"] != alternate and client.frame["writable"]
        packet = client.packet({"kind": "key", "key": "enter"})
        name = "queued-alt" if alternate else "queued-main"
        done = folder / (name + "-done")
        done.unlink(missing_ok=True)
        (folder / name).touch()
        sm.eventually(done.exists, name, interval=.0005)
        # No frame request between the PTY write and this old key.
        assert client.post("input", packet)["status"] in ("gone", "busy"), name
        marker = "备用缓冲" if alternate else "已清空"
        client.choose(host, pane, lambda f: f["alternate"] == alternate and marker in sm.text(f))
        assert (folder / "received").read_bytes() == b""
    print(f"ok  {folder.name.title()} foreground   queued screen switches rejected stale Enter",
          flush=True)
    # DECCKM changes the encoding without changing the displayed primary
    # screen. The cursor report proves the parser has passed that change.
    # Keep the same phone frame for both keys and verify every PTY byte.
    assert not client.frame["alternate"] and client.frame["writable"]
    received = folder / "received"
    expected = b""
    for mode, code in (("application", b"\033OA"), ("normal", b"\033[A")):
        (folder / ("confirm-" + mode)).touch()
        pattern = re.compile(re.escape(expected) + rb"\x1b\[\d+;\d+R")
        report = sm.eventually(lambda: pattern.fullmatch(received.read_bytes()),
                               f"{folder.name} {mode} cursor report")
        client.send({"kind": "key", "key": "up"})
        expected = report[0] + code
        sm.eventually(lambda: received.read_bytes() == expected, f"{folder.name} {mode} key")
    print(f"ok  {folder.name.title()} foreground   primary Up followed both cursor modes",
          flush=True)
    return expected


def check_exit(sm, h, client, host, app, pane, received):
    folder = h.path / host / app
    (folder / "refill").touch()
    live = client.choose(host, pane, lambda f: "即将退出" in sm.text(f))
    request = dict(client.target, generation=live["generation"])
    first = page(sm, client, app, request, live["history_cursor"])
    stale = dict(request, cursor=first["cursor"])
    assert stale["cursor"] and live["writable"]
    (folder / "exit").touch()
    if app != "aether":
        sm.eventually(lambda: (host, app) not in client.catalog() and h.apps[host, app].poll() == 0,
                      f"{app} closed pane")
    # Aether retains the transcript under a new read-only generation.
    # All five must retire the view, including its cursor and write lease.
    sm.eventually(lambda: client.post("history", stale)["status"] == "gone",
                  f"{app} retired history")
    client.post("input", client.packet({"kind": "key", "key": "enter"}), expected=409)
    assert client.post("frame", client.target)["status"] == "gone"
    if app == "aether":
        kept = client.choose(host, pane, lambda f: not f["writable"] and "会话结束" in sm.text(f))
        assert kept["generation"] != live["generation"]
        client.post("input", client.packet({"kind": "key", "key": "enter"}), expected=403)
        assert collect(sm, client, app, kept)[0] == list(range(BASE))
    assert (folder / "received").read_bytes() == received
    result = "retained read-only transcript" if app == "aether" else "removed pane"
    print(f"ok  {host}/{app}   exit during review   {result}", flush=True)


def run(sm, h):
    # Populate every PTY before pairing or even starting the broker.
    for host, apps in sm.HOSTS.items():
        for app in apps:
            h.launch(host, app)
    for host, app in h.apps:
        sm.eventually((h.path / host / app / "ready").exists, f"{app} fixture", 40)
    h.start_relay()
    for host in sm.HOSTS:
        h.host(host)
    _, invitation = h.serve("history")
    client = sm.Phone(invitation)
    listing = h.await_apps(client)
    received = dict.fromkeys(h.apps, b"")
    for host, app in h.apps:
        check(sm, h, client, host, listing[host, app], pause=app == "anvil")
        if app in ("ember", "frost") and h.args.wayland_hidden:
            received[host, app] = check_queued_switch(
                sm, h.path / host / app, client, host, listing[host, app])
    if h.args.exit:
        for host, app in h.apps:
            check_exit(sm, h, client, host, app, listing[host, app], received[host, app])
    client.post("disconnect", expected=204)


def hidden_wayland(sm, h):
    """The first read or key must observe the PTY, even without a compositor paint."""
    host, app = "studio", "ember"
    h.launch(host, app)
    folder = h.path / host / app
    sm.eventually((folder / "ready").exists, "Ember initial PTY", 40)
    hidden = sm.hide_wayland_ember(h)
    h.start_relay()
    _, invitation = h.serve("covered")
    client = sm.Phone(invitation)
    pane = h.await_apps(client)[host, app]
    client.choose(host, pane, lambda f: "初始完成" in sm.text(f))

    def produce(name):
        (folder / name).touch()
        sm.eventually((folder / (name + "-done")).exists, f"hidden {name}")
        # Allow the reader to publish without a phone poll or a frame callback.
        time.sleep(.5)
        if name != "exit":
            assert hidden()

    def first(name, marker, alternate):
        produce(name)
        # A temporarily busy terminal may retry. A stale successful frame fails.
        frame = sm.eventually(client.read, f"first hidden frame after {name}")
        assert frame["alternate"] == alternate and marker in sm.text(frame), name
        client.frame = frame

    first("append", "追加完成", False)
    first("alternate", "备用缓冲", True)
    assert not client.frame.get("history_cursor")
    first("primary", "追加完成", False)
    assert collect(sm, client, app, client.frame, BASE + EXTRA)[0] == list(range(BASE + EXTRA))
    client.choose(host, pane, lambda f: f["writable"])
    first("burst", "突发完成", False)
    total = BASE + EXTRA + BURST
    assert collect(sm, client, app, client.frame, total)[0] == list(range(total))
    stale = dict(client.target, generation=client.frame["generation"],
                 cursor=client.frame["history_cursor"])
    produce("background")
    assert client.post("history", stale)["status"] == "expired"
    client.choose(host, pane, lambda f: f["writable"] and "后台完成" in sm.text(f))
    expected = b""
    for mode, code in (("application", b"\033OA"), ("normal", b"\033[A")):
        produce(mode)
        # Deliberately no intermediate frame. The arrow itself wakes the owner.
        client.send({"kind": "key", "key": "up"})
        expected += code
        sm.eventually(lambda: (folder / "received").read_bytes() == expected, f"hidden {mode} key")
    produce("exit")
    stale = client.packet({"kind": "key", "key": "enter"})
    assert client.post("input", stale)["status"] in ("read_only", "gone")
    assert (folder / "received").read_bytes() == expected
    client.post("disconnect", expected=204)
    print(f"ok  Ember hidden Wayland   {total} rows, 65536 while frozen, screen changes, keys and exit", flush=True)


def resized_frost(sm, h):
    # This optional desktop regression only touches the Frost process started
    # here, on the Xvfb created for this invocation. The phone stays read-only.
    display = re.fullmatch(r":([1-9]\d*)(?:\.\d+)?", os.environ.get("DISPLAY", ""))
    if not display:
        raise RuntimeError("requires private Xvfb")
    server = int(Path(f"/tmp/.X{display[1]}-lock").read_text())
    if Path(f"/proc/{server}/exe").resolve().name != "Xvfb":
        raise RuntimeError("refusing to resize outside Xvfb")
    app, host = "frost", "lab"
    h.launch(host, app, access="read")
    h.start_relay()
    h.host(host)
    _, invitation = h.serve("resize", control=False)
    client = sm.Phone(invitation)
    pane = h.await_apps(client)[host, app]
    proc = h.apps[host, app]

    def x(*parts):
        if proc.poll() is not None:
            raise RuntimeError("test Frost exited")
        return subprocess.check_output(["xdotool", *parts], env=h.env[host],
                                       text=True, timeout=5).strip()

    def check_screen(live):
        assert not live["writable"] and not live["alternate"]
        rows = list(live["rows"])
        request = dict(client.target, generation=live["generation"])
        cursor = live["history_cursor"]
        while cursor and len(numbered(rows)) < BASE:
            packet = page(sm, client, app, request, cursor)
            rows[:0] = packet["rows"]
            cursor = packet["cursor"]
            assert len(rows) < 1024
        assert numbered(rows) == list(range(BASE))
        return live["cols"], len(live["rows"]) - live["history"]

    def ready(frame):
        return "初始完成" in sm.text(frame)

    last = check_screen(client.choose(host, pane, ready))
    window, = x("search", "--onlyvisible", "--pid", str(proc.pid)).splitlines()
    for width, height in [(850, 480), (1536, 960), (1050, 620)]:
        if x("getwindowpid", window) != str(proc.pid):
            raise RuntimeError("test Frost window changed owner")
        x("windowsize", window, str(width), str(height))

        def resized():
            frame = client.read()
            if frame and ready(frame):
                cols, rows = frame["cols"], len(frame["rows"]) - frame["history"]
                return cols != last[0] and rows != last[1]
            return False

        sm.eventually(resized, "Frost geometry update")
        time.sleep(.65)  # let deferred history normalization settle
        last = check_screen(client.choose(host, pane, ready))
    assert (h.path / host / app / "received").read_bytes() == b""
    client.post("disconnect", expected=204)
    print(f"ok  Frost  three physical resizes retained {BASE} rows and clusters", flush=True)


def compatibility(sm, h):
    # Each mixed-version lane must keep its old live view and typed input.
    # No new field or operation may reach an unmodified v1 decoder.
    previous = h.args.legacy_dir
    current = h.args.bin_dir
    h.launch("office", "frost")
    h.launch("lab", "anvil")
    h.args.bin_dir = previous
    h.launch("lab", "ember")
    if (previous / "frost").is_file():
        h.launch("lab", "frost")
    h.args.bin_dir = current
    h.start_relay()
    h.jwm = previous / "jwm-remote"
    h.host("office")
    h.jwm = current / "jwm-remote"
    h.host("lab")
    for gateway, directory in [("new", current), ("old", previous)]:
        h.jwm = directory / "jwm-remote"
        proc, invitation = h.serve(f"gateway-{gateway}")
        client = sm.Phone(invitation)
        listing = h.await_apps(client)
        for host, app in h.apps:
            pane = listing[host, app]
            frame = client.choose(host, pane, lambda f: "初始完成" in sm.text(f))
            assert frame["writable"]
            expect = gateway == "new" and host == "lab" and app == "anvil"
            assert bool(frame.get("history_cursor")) == expect, (gateway, host, app)
            log = h.path / host / app / "received"
            before = log.read_bytes()
            client.send({"kind": "text", "text": "好", "submit": False})
            sm.eventually(lambda: log.read_bytes() == before + "好".encode(), f"{app} legacy input")
        client.post("disconnect", expected=204)
        sm.stop(proc)
        print(f"ok  {gateway} gateway   legacy app, legacy host and current peers", flush=True)


def check_cards(sm, h, client, host, app, pane):
    folder = h.path / host / app
    ready = folder / "ready"
    sm.eventually(ready.exists, f"{app} Bash prompt")
    script = folder / "output.sh"
    script.write_text(r"""set -eu
cd "$(dirname "$0")"
rows() {
    local n
    for ((n=$1; n<$2; n++)); do
        printf '\033[31;1mHL%04d 中文\033[0m e\u0301👩‍💻\033[8mHIDDEN_SECRET\033[0m!\n' "$n"
    done
}
if [[ $1 = 1 ]]; then
    rows 0 180
    echo INITIAL
    while [[ ! -e continue ]]; do sleep .025; done
    rows 180 212
    echo FINISHED
elif [[ $1 = 2 ]]; then
    rows 212 260
    echo NEXT
elif [[ $1 = 3 ]]; then
    rows 260 380
    echo GROWING
    while [[ ! -e overflow ]]; do sleep .025; done
    rows 380 850
    echo OVERSIZE
else
    rows $((846+$1)) $((847+$1))
fi
""")

    def command(n):
        client.choose(host, pane, lambda f: f["writable"])
        client.send({"kind": "text", "text": f"bash {shlex.quote(str(script))} {n}", "submit": True})

    def prompt(n):
        sm.eventually(lambda: ready.read_text().strip() == str(n), f"{app} command {n}", interval=.03)

    def read(marker):
        return client.choose(host, pane, lambda f: marker in sm.text(f))

    # Freeze while output is active. The first page request arrives after
    # the shell has completed the command and reset its embedded grid.
    command(1)
    live = read("INITIAL")
    (folder / "continue").touch()
    prompt(1)
    assert collect(sm, client, app, live)[0] == list(range(180))
    assert collect(sm, client, app, read("FINISHED"))[0] == list(range(212))
    command(2)
    prompt(2)
    assert collect(sm, client, app, read("NEXT"))[0] == list(range(260))
    if not h.args.cards_eviction:
        return

    # Block and Chat finalize into a bounded card cache. Unified continues
    # to use the same physical terminal, including the earlier commands.
    continuous = h.args.mode == "unified"
    command(3)
    ids, _, request, keys = collect(sm, client, app, read("GROWING"))
    assert ids == list(range(380)) and len(keys) >= 3
    (folder / "overflow").touch()
    prompt(3)
    for key in keys:
        if continuous:
            page(sm, client, app, request, key)
        else:
            sm.eventually(lambda: client.post("history", dict(request, cursor=key))["status"]
                          == "expired", f"{app} discarded card")
    ids, clipped, _, _ = collect(sm, client, app, read("OVERSIZE"))
    if continuous:
        assert ids == list(range(850))
    else:
        assert clipped and 250 <= len(ids) <= 384
        assert ids == list(range(850 - len(ids), 850))
    for n in range(4, 56):
        command(n)
        prompt(n)
    ids, clipped, _, _ = collect(sm, client, app, read("HL0901"))
    assert ids == list(range(0 if continuous else 854, 902))
    assert continuous or clipped

    # Disconnect and reconnect the host without closing the PTY. Its active
    # scrollback survives, but a new broker must not inherit cached cards.
    sm.stop(h.hosts[host])
    sm.eventually(lambda: (host, app) not in client.catalog(), f"{app} host disconnected")
    h.host(host, invite=False)
    new = sm.eventually(lambda: client.catalog().get((host, app)), f"{app} host reconnected", 25)
    assert new["id"] == pane["id"]
    fresh = client.choose(host, new, lambda f: f["writable"])
    assert collect(sm, client, app, fresh)[0] == (ids if continuous else [])
    command(56)
    prompt(56)
    assert collect(sm, client, app, read("HL0902"))[0] == (ids + [902] if continuous else [902])
    print(f"ok  {app}   {h.args.mode}   oversized command, 52 cards, broker reconnect", flush=True)


def gtk(sm, h):
    # A card is only retained if the broker was connected when it completed.
    h.start_relay()
    for host, app in [("office", "forge"), ("lab", "anvil")]:
        h.host(host)
        h.launch(host, app)
    _, invitation = h.serve("gtk")
    client = sm.Phone(invitation)
    listing = h.await_apps(client)
    label = "locked" if h.args.bin_dir == h.args.gtk_locked_dir else "current"
    for host, app in h.apps:
        pane = listing[host, app]
        folder = h.path / host / app
        if h.args.mode == "raw":
            # An unchanged GTK pin exposes the latest Shell grid only.
            frame = client.choose(host, pane, lambda f: "初始完成" in sm.text(f))
            assert frame["writable"] and not frame.get("history_cursor")
            client.send({"kind": "text", "text": "好", "submit": False})
            sm.eventually(lambda: (folder / "received").read_bytes() == "好".encode(),
                          f"{app} locked GTK Shell input")
            print(f"ok  {app}   {label} GTK   Shell live-only fallback", flush=True)
        else:
            check_cards(sm, h, client, host, app, pane)
            print(f"ok  {app}   {label} GTK   {h.args.mode}  180→212→260 rows", flush=True)
    client.post("disconnect", expected=204)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="""Examples:
  %(prog)s --bin-dir "$BIN" --exit --resize-frost
  %(prog)s --bin-dir "$BIN" --wayland-hidden
  %(prog)s --bin-dir "$BIN" --cards-eviction --gtk-locked-dir "$BIN/locked"
  %(prog)s --bin-dir "$BIN" --cards --legacy-dir "$PREVIOUS"
""")
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--legacy-dir", type=Path, help="also test mixed versions against v1")
    parser.add_argument("--resize-frost", action="store_true", help="check desktop resize with xdotool")
    parser.add_argument("--cards", action="store_true", help="also test GTK command history")
    parser.add_argument("--cards-eviction", action="store_true",
                        help="include --cards and test overflow, count limits and broker reconnects")
    parser.add_argument("--exit", action="store_true", help="also end each test PTY during review")
    parser.add_argument("--wayland-hidden", action="store_true",
                        help="test Ember and Frost screens and cursor keys, then covered Ember in Sway")
    parser.add_argument("--gtk-locked-dir", type=Path, help="also test unmodified GTK pin builds")
    args = parser.parse_args()
    args.bin_dir = args.bin_dir.resolve()
    if args.legacy_dir:
        args.legacy_dir = args.legacy_dir.resolve()
    if not __debug__:
        parser.error("run without -O so assertions are active")
    sm = SimpleNamespace(**runpy.run_path(str(SELF.with_name("native-terminal-remote-smoke.py"))))
    if not os.environ.pop("JTERM_PRIVATE_HISTORY_XVFB", ""):
        with tempfile.TemporaryDirectory(prefix="history-xvfb-") as root:
            env = sm.private_env(Path(root))
            env["JTERM_PRIVATE_HISTORY_XVFB"] = "1"
            return subprocess.call(["xvfb-run", "-a", "-s", "-screen 0 1650x1050x24 -nolisten tcp",
                                    sys.executable, *sys.argv], env=env)
    if os.environ.get("DISPLAY", "").split(":")[-1].split(".")[0] in ("", "0"):
        parser.error("requires a private Xvfb display")
    args.fixture_script, args.backend = SELF, "x11"
    args.netns = args.tabs = False
    args.relay_binary = None

    def suite(test, mode="raw", directory=None):
        case = SimpleNamespace(**vars(args), mode=mode)
        case.bin_dir = directory or args.bin_dir
        with tempfile.TemporaryDirectory(prefix="jth-", dir="/tmp") as tmp, ExitStack() as stack:
            h = sm.Harness(Path(tmp), case, stack)
            h.jwm = args.bin_dir / "jwm-remote"
            test(sm, h)

    suite(run)
    if args.resize_frost:
        suite(resized_frost)
    if args.legacy_dir:
        suite(compatibility)
    if args.cards or args.cards_eviction:
        for mode in ("block", "chat", "unified"):
            suite(gtk, mode)
    if args.gtk_locked_dir:
        args.gtk_locked_dir = args.gtk_locked_dir.resolve()
        for mode in ("raw", "block", "chat", "unified"):
            suite(gtk, mode, args.gtk_locked_dir)
    if args.wayland_hidden:
        for key in ("DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS"):
            os.environ.pop(key, None)
        args.backend = "wayland"
        suite(hidden_wayland)
    return 0


if __name__ == "__main__":
    os.umask(0o077)
    if sys.argv[1:2] == ["--fixture"]:
        fixture(Path(sys.argv[2]))
    else:
        sys.exit(main())
