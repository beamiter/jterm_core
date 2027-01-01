#!/usr/bin/env python3
"""Check one phone Send through real PTYs and a real, offline Codex CLI.

Run with --bin-dir DIR [--codex /path/to/codex]. DIR contains jwm-remote and
the Linux terminals. Every process uses disposable homes, an isolated Xvfb
display and loopback in a fresh network namespace. The only model provider
is an in-process fixture. No existing Codex session or credentials are used.
Use --history-lines 312 to read a long answer and resume the same session.
Inline mode uses the read-only history API. With --alternate always the
test explicitly sends PgUp and PgDn to the disposable full-screen Codex.
"""
import argparse
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import runpy
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time

HERE = Path(__file__).resolve().parent
LAB = runpy.run_path(str(HERE / "native-terminal-remote-smoke.py"))
PROTOCOL = runpy.run_path(str(HERE / "terminal-performance/codex-cli/protocol.py"))
eventually = LAB["eventually"]


class Offline(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        data = b'{"object":"list","data":[{"id":"test-local","object":"model","created":0,"owned_by":"test"}]}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        app = self.path.split("/")[1]
        if app not in self.server.events or self.path != f"/{app}/v1/responses":
            return self.send_error(404)
        size = int(self.headers.get("Content-Length", "0"))
        if not 0 < size < 2 * 1024 * 1024:
            return self.send_error(413)
        record = PROTOCOL["user_request"](json.loads(self.rfile.read(size)), time.monotonic_ns())
        # The CLI can make a separate background request to title the thread.
        if record["text"].startswith("Generate a concise, single-line task title"):
            label = "Test"
        else:
            events = self.server.events[app]
            events.append(record)
            label = f"ACK-{app}-{len(events)}"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def emit(kind, **fields):
            raw = json.dumps(dict(type=kind, **fields))
            self.wfile.write(f"event: {kind}\ndata: {raw}\n\n".encode())

        def item(value):
            return dict(id=f"msg-{label}", type="message", role="assistant", phase="final_answer",
                        content=[dict(type="output_text", text=value)])

        reply = f"resp-{label}"
        if getattr(self.server, "activity", False) and label != "Test" and len(events) <= 3:
            # Empty, private Codex home. Use a built-in tool to create
            # structured activity without executing shell commands.
            call = dict(type="function_call", id=f"fc-{label}", call_id=f"call-{label}",
                        name="list_mcp_resources", arguments="{}")
            emit("response.created", response={"id": reply})
            emit("response.output_item.added", item=dict(call, arguments=""))
            emit("response.output_item.done", item=call)
            emit("response.completed", response=dict(id=reply,
                 usage=dict(input_tokens=1, output_tokens=1, total_tokens=2)))
            self.wfile.flush()
            return
        value = label
        if self.server.history_lines and label == f"ACK-{app}-1":
            records = [f"JR{i:05} 终端回看" for i in range(1, self.server.history_lines + 1)]
            if getattr(self.server, "wrapped", False):
                # Include repeated continuations and abrupt height changes.
                records = [line + " " + "路径/模拟/" * (13 if i // 31 % 2 else i % 2)
                           for i, line in enumerate(records, 1)]
            value = "```text\n" + "\n".join(records) + "\n```\n\n" + label
        emit("response.created", response={"id": reply})
        emit("response.output_item.added", item=item(""))
        emit("response.output_text.delta", delta=value)
        emit("response.output_item.done", item=item(value))
        emit("response.completed", response=dict(id=reply, end_turn=True,
             usage=dict(input_tokens=1, output_tokens=1, total_tokens=2)))
        self.wfile.flush()


def launcher(h, app, server):
    home = h.path / "studio" / app / "offline"
    home.mkdir(mode=0o700)
    (home / "config.toml").write_text(f'''model="test-local"
model_provider="offline"
approval_policy="never"
sandbox_mode="read-only"
web_search="disabled"
check_for_update_on_startup=false
[analytics]
enabled=false
[feedback]
enabled=false
[model_providers.offline]
name="Loopback JTerm"
base_url="http://127.0.0.1:{server.server_port}/{app}/v1"
wire_api="responses"
requires_openai_auth=false
supports_websockets=false
request_max_retries=0
stream_max_retries=0
[tui]
animations=false
alternate_screen="{h.args.alternate}"
notifications=false
''')
    path = home / "start"
    args = [str(h.args.codex), "--no-daemon", f"initial-{app}"]
    if h.args.history_lines and h.args.alternate == "never":
        args.insert(1, "--no-alt-screen")
    path.write_text("#!/bin/sh\nexport NO_PROXY=127.0.0.1 CODEX_HOME=" + shlex.quote(str(home))
                    + '\n: > "$CODEX_HOME/started"\nexec ' + shlex.join(args) + "\n")
    path.chmod(0o700)
    return shlex.quote(str(path))


def initial_prompt(h, phone, app, events, server):
    """Distinguish a missing Enter from a slow cold start of the offline CLI."""
    command = launcher(h, app, server)
    started = h.path / "studio" / app / "offline" / "started"
    begin = time.monotonic_ns()
    phone.send(dict(kind="text", text=command, submit=True))
    eventually(started.is_file, f"{app} launcher after one shell submit", timeout=8, interval=.025)
    launched_ms = round((time.monotonic_ns() - begin) / 1e6)
    label = f"ACK-{app}-1"

    def request_started():
        # Keep the live view up to date while Codex initializes a fresh home.
        if not events:
            phone.echoed(label)
        return events[0] if events else None

    first = eventually(request_started, f"{app} offline CLI initialization", timeout=55)
    eventually(lambda: label in LAB["text"](phone.frame).replace("\n", "") or phone.echoed(label),
               f"{app} first model reply on screen", timeout=8)
    assert [event["text"] for event in events] == [f"initial-{app}"], app
    print(f"boot  {app} launcher={launched_ms}ms first_request={round((first['ns'] - begin) / 1e6)}ms"
          f" reply_visible={round((time.monotonic_ns() - begin) / 1e6)}ms", flush=True)


def check_history(phone, pane, app, count):
    def ready(frame):
        return frame["writable"] and f"ACK-{app}-1" in LAB["text"](frame)

    frame = phone.choose("studio", pane, ready)
    assert not frame["alternate"] and frame.get("history_cursor"), app
    content = LAB["text"](frame)
    cursor = frame["history_cursor"]
    walked = set()
    request = dict(phone.target, generation=frame["generation"])

    def page():
        reply = phone.post("history", dict(request, cursor=cursor))
        if reply["status"] == "busy":
            return None
        assert reply["status"] == "history", (app, reply["status"])
        return reply

    while cursor and "JR00001 终端回看" not in content:
        assert cursor not in walked and len(walked) < 32, app
        walked.add(cursor)
        reply = eventually(page, f"{app} older Codex reply")
        content = LAB["text"](reply) + "\n" + content
        cursor = reply["cursor"]
    numbers = [int(n) for n in re.findall(r"JR(\d{5}) 终端回看", content)]
    assert numbers == list(range(1, count + 1)), (app, len(numbers), numbers[:2], numbers[-2:])
    phone.choose("studio", pane, ready)
    print(f"ok  {app} inline Codex reply, {count} lines, {len(walked)} older pages, live again", flush=True)


def check_fullscreen(phone, pane, app, count):
    """Cover both directions of the application's own alternate-screen viewer."""
    label = f"ACK-{app}-1"
    initial = phone.choose("studio", pane, lambda f: f["writable"] and label in LAB["text"](f))
    generation = initial["generation"]

    def rows(frame):
        assert frame["alternate"] and not frame.get("history_cursor"), app
        assert frame["generation"] == generation and frame["writable"], app
        return [int(n) for n in re.findall(r"JR(\d{5}) 终端回看", LAB["text"](frame))]

    visible = rows(initial)
    assert visible and visible[-1] == count, (app, visible[-2:])
    for key in ("page_up", "page_down"):
        up = key == "page_up"
        seen = set(visible)
        pages = 0

        def moved():
            frame = phone.read()
            if frame is None:
                return
            current = rows(frame)
            if not current or current != list(range(current[0], current[-1] + 1)):
                return
            advanced = current[0] < visible[0] if up else current[-1] > visible[-1]
            if advanced:
                phone.frame = frame
                return current

        while (visible[0] > 1 if up else visible[-1] < count):
            # Very short terminal panes may advance just a few rows per tap.
            # Every successful page must advance at least one numbered row.
            assert pages < count, (app, key)
            packet = phone.send(dict(kind="key", key=key))
            phone.post("input", packet, 409)
            visible = eventually(moved, f"{app} {key} #{pages + 1}", timeout=5, interval=.045)
            seen.update(visible)
            pages += 1
        assert seen == set(range(1, count + 1)), (app, key, len(seen))
        print(f"ok  {app} full-screen Codex {key}, {count} lines, {pages} pages", flush=True)
    phone.choose("studio", pane, lambda f: f["generation"] == generation and label in LAB["text"](f))


def exercise_browser(h, page, tile, swipe, assert_locked, options, *, hold_session=None):
    """Run the same offline CLI fixture through JWM's paired Chrome touch test."""
    if not __debug__ or os.getpid() != 1 or {n for _, n in socket.if_nameindex()} != {"lo"}:
        raise RuntimeError("an isolated browser test with loopback only is required")
    legacy = options.codex_view == "legacy-frost"
    inline = options.codex_view == "inline"
    h.args.codex = options.codex.resolve()
    h.args.alternate = "never" if inline else "always"
    count = h.args.history_lines = options.codex_lines
    expected = set(range(1, count + 1))
    apps = ["frost"] if legacy else LAB["APPS"]
    server = h.stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), Offline))
    server.events = {app: [] for app in apps}
    server.history_lines = count
    server.wrapped = getattr(options, "codex_swipe", None) == "wrap"
    server.activity = getattr(options, "codex_activity", False)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    h.stack.callback(server.shutdown)
    receipts = []

    def receipt(response):
        if response.url.endswith("/terminal/input"):
            receipts.append(response.status)

    page.on("response", receipt)
    rows = page.locator("#rows")

    def numbers():
        return [int(n) for n in re.findall(r"JR(\d{5})", rows.inner_text())]

    def tap(selector):
        with page.expect_response("**/terminal/input") as sent:
            page.tap(selector)
        assert sent.value.status == 200 and sent.value.json()["status"] == "accepted"

    def arm():
        if page.locator("#text").is_hidden():
            page.tap("#arm:enabled")
            page.tap("#sheet-body button.primary")
            page.locator("#text").wait_for()

    def submit(text, enter=True):
        if (page.locator("#submit-mode").get_attribute("aria-pressed") == "true") != enter:
            page.tap("#submit-mode")
        page.fill("#text", text)
        tap("#send:enabled")

    def verify(app, index, text):
        requests = server.events[app]
        # A slow fresh CLI boot must not mask a missing shell Enter or
        # output scrolled off a tiny desktop tile by the Codex status bar.
        initial = index == (4 if server.activity else 1)
        if initial:
            started = h.path / "studio" / app / "offline" / "started"
            eventually(started.is_file, f"{app} shell launcher", timeout=8, interval=.025)
        eventually(lambda: len(requests) >= index, f"{app} offline request #{index}",
                   timeout=55 if initial else 8, interval=.05)
        rows.filter(has_text=f"ACK-{app}-{index}").wait_for(timeout=12000)
        page.wait_for_timeout(300)
        assert len(requests) == index and requests[-1]["text"] == text, (app, index)

    def read_history(app):
        seen = set(numbers())
        gestures = 0
        while 1 not in seen and gestures < count:
            swipe()
            gestures += 1
            seen.update(numbers())
            if page.locator("#older").text_content() == "已到可读记录开头":
                break
        assert seen == expected and page.locator("#text").is_hidden(), (app, len(seen))
        page.tap("#bottom:visible")
        rows.filter(has_text=f"ACK-{app}-1").wait_for()
        arm()
        print("ok  inline", app, gestures, "swipes", len(seen), "exact rows", flush=True)
        return 0

    def native_activity(app, before):
        # The isolated server requests three local, empty resource listings.
        # Toggling the activity is UI-only: it must not start another turn.
        verify(app, 4, f"initial-{app}")
        page.wait_for_selector("#codex:visible")
        toggle = page.locator(".codex-toggle")
        if inline:
            # Several busy reads during a desktop repaint can already
            # have revoked input. In both cases require read-only review.
            page.wait_for_selector('#live[data-state="ok"]')
            if page.locator("#lock").is_visible():
                page.tap("#lock")
            page.wait_for_selector("#arm:enabled")
            assert page.locator("#text").is_hidden()
            # A narrow split can put the entire group on an older page.
            for _ in range(5):
                if toggle.count():
                    break
                swipe()
                page.wait_for_timeout(240)
            toggle.first.tap()
            page.wait_for_selector('.codex-toggle.local[aria-expanded="true"]')
            # A 17-column split wraps even the tool name across three
            # distinct terminal rows with hanging indents.
            expanded = "".join(rows.inner_text().split())
            assert "Called" in expanded and "codex.list_mcp_resources" in expanded, app
            toggle.first.tap()
            page.wait_for_selector('.codex-toggle.local[aria-expanded="false"]')
            assert len(receipts) == before + 1
            if page.locator("#terminal.reviewing").count():
                page.tap("#bottom")
                page.wait_for_selector('#live[data-state="ok"]')
            arm()
        else:
            for _ in range(3):
                if toggle.count():
                    break
                swipe()
                page.wait_for_timeout(300)
            tap('.codex-toggle.native[aria-expanded="false"]:enabled')
            page.wait_for_selector('.codex-toggle.native[aria-expanded="true"]:enabled')
            tap('.codex-toggle.native[aria-expanded="false"]:enabled')
            page.wait_for_function("""() =>
              document.querySelectorAll('.codex-toggle.native[aria-expanded=true]').length === 2""")
            assert "Called" in rows.inner_text() or "3 tool calls" in rows.inner_text(), app
            for n in (1, 0):
                with page.expect_response("**/terminal/input") as sent:
                    toggle.nth(n).tap()
                assert sent.value.json()["status"] == "accepted"
                page.wait_for_function("""n =>
                    document.querySelectorAll('.codex-toggle.native[aria-expanded=true]').length === n""", arg=n)
                page.wait_for_selector(".codex-toggle.native:enabled")
            assert len(receipts) == before + 5
            tap('#keys button[data-key="escape"]')
            page.wait_for_timeout(460)
            if page.locator("#bottom.remote-latest").is_visible():
                tap("#bottom.remote-latest:enabled")
        prompt = "第一行\n  保留缩进和 e\u0301 👩‍💻"
        page.wait_for_selector('#text[placeholder="向 Codex 提问"]')
        page.tap("#codex")
        page.tap("#codex-prompt:enabled")
        page.fill("#draft-text", prompt)
        assert len(server.events[app]) == 4
        tap("#sheet-body button.primary")
        verify(app, 5, prompt)
        page.tap("#codex")
        tap('[data-action="slash"]:enabled')
        rows.filter(has_text="/model").wait_for(timeout=6000)
        assert len(server.events[app]) == 5
        assert receipts[before:] == [200] * (len(receipts) - before)
        print("ok  Codex activity", app, options.codex_view,
              "expand and collapse, exactly one multi-line prompt, slash menu", flush=True)

    def swipe_transcript(app):
        # Inspect actual phone pixels, not just the CLI grid. A single
        # row number that never enters the viewport fails the test.
        cdp = page.context.new_cdp_session(page)
        posted = []
        origins = len(receipts)

        def record(request):
            if request.url.endswith("/terminal/input"):
                posted.append(request.post_data_json)

        def visible():
            return page.eval_on_selector("#screen", r"""box => {
              const area = box.getBoundingClientRect();
              return [...box.querySelectorAll('#rows > div')].flatMap(line => {
                const b = line.getBoundingClientRect();
                if (!b.height || b.top < area.top - 2 || b.bottom > area.bottom + 2) return [];
                return [...line.innerText.matchAll(/JR(\d{5})/g)].map(v => Number(v[1]));
              });
            }""")

        def swipe_once(up):
            before, previous = len(posted), numbers()
            rect = page.locator("#screen").bounding_box()
            for i in range(10):
                fraction = .17 + .07 * i if up else .80 - .07 * i
                point = dict(x=rect["x"] + rect["width"] * .5, y=rect["y"] + rect["height"] * fraction)
                cdp.send("Input.dispatchTouchEvent", dict(type="touchMove" if i else "touchStart",
                                                         touchPoints=[point]))
                page.wait_for_timeout(20)
            page.wait_for_timeout(100)  # let go at rest
            cdp.send("Input.dispatchTouchEvent", dict(type="touchEnd", touchPoints=[]))
            page.wait_for_timeout(170)
            if len(posted) != before:
                assert len(posted) == before + 1
                msg = posted[-1]
                action = msg["input"]["action"]
                assert msg["alternate"] and msg["input"]["kind"] == "codex" and action["name"] == "scroll"
                assert 1 <= action["lines"] * (-1 if up else 1) <= 16
                page.wait_for_selector("#send:enabled")
                for _ in range(20):
                    if numbers() != previous:
                        break
                    page.wait_for_timeout(60)

        page.on("request", record)
        try:
            page.locator("#codex").wait_for()
            wrapped = page.locator("#wrap").get_attribute("aria-pressed") == "true"
            if wrapped != server.wrapped:
                page.tap("#wrap")
            assert page.inner_text("#wrap") == ("自动换行" if server.wrapped else "原始排版")
            for up in (True, False):
                seen = set(visible())
                for gesture in range((4 if server.wrapped else 1) * count + 1):
                    if (1 if up else count) in seen:
                        break
                    swipe_once(up)
                    seen.update(visible())
                assert seen == expected, (app, up, len(seen), sorted(expected - seen)[:12])
                print("ok  Codex", "wrapped" if server.wrapped else "raw", app,
                      "older" if up else "newer", gesture, "swipes", len(seen), "visible rows", flush=True)
            # A tall grid full of wrapped output can take many local swipes
            # before the phone needs to scroll the desktop at all.
            before = len(posted)
            for _ in range(60):
                if page.locator("#bottom.remote-latest").is_visible() or len(posted) >= before + 4:
                    break
                swipe_once(True)
            tap("#bottom.remote-latest:enabled")
            assert posted[-1]["input"] == {"kind": "codex", "action": {"name": "latest"}}
            page.locator("#bottom.remote-latest").wait_for(state="hidden")
            rows.filter(has_text=f"ACK-{app}-1").wait_for()
            assert len({msg["seq"] for msg in posted}) == len(posted)
            assert receipts[origins:] == [200] * len(posted)
            return len(posted)
        finally:
            page.remove_listener("request", record)
            cdp.detach()

    def read_fullscreen(app):
        arm()
        page.tap("#pin-keys:enabled")
        assert page.inner_text("#pin-keys") == "恢复常用键"
        visible = numbers()
        assert visible and visible[-1] == count, app
        total = 0
        packets = []

        def record(request):
            if request.url.endswith("/terminal/input"):
                msg = request.post_data_json
                packets.append((msg.get("alternate"), msg["input"].get("key"), msg["seq"]))

        def at_end(lines, up):
            return lines[0] == 1 if up else lines[-1] == count

        def gesture(key, up, previous):
            selector = f'#keys button[data-key="{key}"]:enabled'
            received, posted = len(receipts), len(packets)
            changes = []
            if hold_session:
                box = page.locator(selector).bounding_box()
                point = dict(x=int(box["x"] + box["width"] / 2), y=int(box["y"] + box["height"] / 2), id=2)
                hold_session.send("Input.dispatchTouchEvent", dict(type="touchStart", touchPoints=[point]))
            else:
                tap(selector)
            deadline = time.monotonic() + (14 if hold_session else 7)
            try:
                while time.monotonic() < deadline:
                    current = numbers()
                    if current and current == list(range(current[0], current[-1] + 1)):
                        advanced = current[0] < previous[0] if up else current[-1] > previous[-1]
                        if advanced:
                            changes.append(current)
                            previous = current
                            if not hold_session or at_end(current, up) or len(changes) == 8:
                                break
                    if (changes and len(changes) == len(receipts) - received
                            and not page.locator("#keys button[data-holding]").count()):
                        break
                    page.wait_for_timeout(16 if hold_session else 45)
                else:
                    raise AssertionError((app, key, "page did not advance", len(changes)))
            finally:
                if hold_session:
                    hold_session.send("Input.dispatchTouchEvent", dict(type="touchEnd", touchPoints=[]))
            if hold_session:
                # Check that releasing the touch didn't generate a click or
                # another scheduled key after the last visible change.
                sent = len(packets) - posted
                page.wait_for_timeout(350)
                assert 1 <= sent <= 8 and sent == len(changes), (app, key, sent, len(changes))
                assert len(packets) - posted == len(receipts) - received == sent
                assert all(alt is True and k == key for alt, k, _ in packets[posted:])
            return changes

        if hold_session:
            page.on("request", record)
        for key in ("page_up", "page_down"):
            up = key == "page_up"
            seen = set(visible)
            turns = gestures = 0
            while not at_end(visible, up):
                assert turns < count, (app, key)
                for current in gesture(key, up, visible):
                    seen.update(current)
                    visible = current
                    turns += 1
                gestures += 1
            assert seen == expected, (app, key, len(seen))
            if hold_session:
                assert turns <= 1 or gestures < turns, (app, key, "no repeats")
                print("ok  held", app, key, turns, "keys", gestures, "gestures",
                      len(seen), "exact rows", flush=True)
            else:
                print("ok  full-screen", app, key, turns, "taps", len(seen), "exact rows", flush=True)
            total += turns
        if hold_session:
            page.remove_listener("request", record)
            assert len({seq for _, _, seq in packets}) == total
        page.tap("#pin-keys:enabled")
        return total

    for app in apps:
        before = len(receipts)
        tile(app).tap()
        page.locator('#live[data-state="ok"]').wait_for()
        arm()
        eventually((h.path / "studio" / app / "ready").is_file, f"{app} shell")
        submit(launcher(h, app, server))
        if server.activity:
            native_activity(app, before)
            assert_locked()
            page.tap("#back")
            page.locator(".session").first.wait_for()
            continue
        verify(app, 1, f"initial-{app}")
        if getattr(options, "codex_swipe", False):
            pages = swipe_transcript(app)
        else:
            pages = read_history(app) if inline else read_fullscreen(app)
        assert len(server.events[app]) == 1 and len(receipts) == before + 1 + pages
        for index, value in enumerate(["手机实测 123", "中文 e\u0301 和 👩‍💻"], 2):
            enter = index == 2 and not legacy
            submit(value, enter)
            if not enter:
                page.wait_for_timeout(580)
                assert len(server.events[app]) == index - 1
                tap("#enter-key:enabled")
            verify(app, index, value)
        assert receipts[before:] == [200] * (1 + pages + (4 if legacy else 3)), app
        assert_locked()
        print("ok  Codex phone", app, options.codex_view, len(receipts) - before,
              "accepted inputs, no duplicates", flush=True)
        page.tap("#back")
        page.locator(".session").first.wait_for()
    assert all(len(log) == (5 if server.activity else 3) for log in server.events.values())
    page.remove_listener("response", receipt)


def exercise(h, server):
    invitation = h.path / "private.json"
    gateway = h.start("gateway", h.env["studio"], h.jwm, "terminal", "serve", "--apps", "all",
                      "--name", "studio", "--allow-input", "--listen", "127.0.0.1:0",
                      "--pair-file", str(invitation))
    eventually(invitation.is_file, "local pairing")
    phone = LAB["Phone"](invitation)
    invitation.unlink()
    for app in h.args.apps:
        h.launch("studio", app)
    catalog = h.await_apps(phone)
    for app, events in server.events.items():
        eventually((h.path / "studio" / app / "ready").is_file, f"{app} shell")
        phone.choose("studio", catalog["studio", app], lambda frame: frame["writable"])
        initial_prompt(h, phone, app, events, server)
        if h.args.history_lines:
            check = check_fullscreen if h.args.alternate == "always" else check_history
            check(phone, catalog["studio", app], app, h.args.history_lines)
            assert len(events) == 1, (app, "paging submitted an unexpected request")

        for index, (text, submit) in enumerate((
            ("手机实测 123", True),
            ("phone send emoji 🚀 and e\u0301", True),
            ("仅文字稍后回车", False),
        ), start=2):
            time.sleep(.28)
            begin = time.monotonic_ns()
            packet = phone.send(dict(kind="text", text=text, submit=submit))
            phone.post("input", packet, 409)
            if not submit:
                time.sleep(.45)
                assert len(events) == index - 1, (app, "text-only caused an early submit")
                begin = time.monotonic_ns()
                phone.send(dict(kind="key", key="enter"))
            eventually(lambda: len(events) >= index, f"{app} request #{index} after one tap", timeout=8)
            eventually(lambda: phone.echoed(f"ACK-{app}-{index}"), f"{app} reply #{index}")
            result = PROTOCOL["outcome"]({"enter_ns": begin, "text": text}, events[index - 1:])
            assert result == "exact", (app, index, result)
        time.sleep(.65)
        assert len(events) == 4, (app, "unexpected request count", len(events))
        print(f"ok  {app} {h.args.mode} alternate={h.args.alternate} one-tap Chinese and emoji,"
              " insert-only then Enter, no retransmission", flush=True)
    phone.post("disconnect", expected=204)
    assert gateway.wait(timeout=8) == 0
    assert all(len(events) == 4 for events in server.events.values())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", required=True, type=Path)
    parser.add_argument("--apps", nargs="+", choices=LAB["APPS"], default=LAB["APPS"])
    parser.add_argument("--mode", choices=("shell", "chat", "unified", "block"), default="shell")
    parser.add_argument("--alternate", choices=("always", "never"), default="never")
    parser.add_argument("--history-lines", type=int, default=0,
                        help="read 180–512 numbered reply lines in the selected screen mode")
    parser.add_argument("--codex", type=Path, default=shutil.which("codex"))
    parser.set_defaults(tabs=False, backend="x11", netns=False)
    args = parser.parse_args()
    if args.history_lines and not 180 <= args.history_lines <= 512:
        parser.error("--history-lines needs 180–512 lines")
    args.bin_dir = args.bin_dir.resolve()
    if not __debug__ or not args.codex or not args.codex.is_file():
        parser.error("requires Codex CLI and Python without -O")
    args.codex = args.codex.resolve()
    if not os.environ.pop("JTERM_OFFLINE_CODEX_XVFB", ""):
        with tempfile.TemporaryDirectory(prefix="phone-codex-") as root:
            env = LAB["private_env"](Path(root))
            env["JTERM_OFFLINE_CODEX_XVFB"] = "1"
            return subprocess.call(["unshare", "--user", "--map-current-user", "--net", "--keep-caps",
                                    "sh", "-ec", 'ip link set lo up; exec "$@"', "sh",
                                    "xvfb-run", "-a", "-s", "-screen 0 1650x1050x24 -nolisten tcp",
                                    sys.executable, *sys.argv], env=env)
    if {name for _, name in socket.if_nameindex()} != {"lo"} or os.getenv("DISPLAY", "") in ("", ":0", ":0.0"):
        parser.error("requires isolated loopback and Xvfb")
    with tempfile.TemporaryDirectory(prefix="jtc-", dir="/tmp") as tmp, ExitStack() as stack:
        h = LAB["Harness"](Path(tmp), args, stack)
        server = stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), Offline))
        server.history_lines = args.history_lines
        server.events = {app: [] for app in args.apps}
        threading.Thread(target=server.serve_forever, daemon=True).start()
        stack.callback(server.shutdown)
        exercise(h, server)
    return 0


if __name__ == "__main__":
    os.umask(0o077)
    sys.exit(main())
