#!/usr/bin/env python3
"""Exercise sidebar continuation, process checks and merge traces without claiming GUI acceptance."""
import http.client
from http.server import BaseHTTPRequestHandler, HTTPServer
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import types
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location(
    "sidebar", Path(__file__).with_name("native-codex-sidebar-smoke.py"))
sidebar = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sidebar)


def user(text):
    return {"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]}


def request(*prompts, **extra):
    return {"model": "synthetic", "stream": True, "input": [user(p) for p in prompts], **extra}


class InitialHandler(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        self.server.fixture.claimed = True
        self.send_response(200)
        self.send_header("Content-Length", "0")
        self.end_headers()


base = types.SimpleNamespace(
    MODEL="synthetic", PROMPT="initial", MAX_REQUEST=256 * 1024, Handler=InitialHandler,
    sse=lambda kind, **fields: ("event: " + kind + "\ndata: " + json.dumps(fields) + "\n\n").encode(),
    message=lambda body: {"id": "initial-message", "content": [{"text": body}]},
)


class Fixture:
    claimed = False

    def __init__(self):
        self.receipts = []

    def record(self, phase):
        self.receipts.append(phase)


class ColdEditTests(unittest.TestCase):
    def test_followup_request_only_accepts_exact_fixture_prompt(self):
        edit = sidebar.COLD_EDIT_PROMPT
        yes = [request("initial", edit),
               request(edit, previous_response_id="resp-sidebar"),
               request("<environment_context>test</environment_context>", "initial", edit)]
        for body in yes:
            self.assertTrue(sidebar.is_cold_edit_followup(base, body))
        no = [request(edit), request("initial", edit, edit), request(edit, "initial"),
              request("initial", "not the fixture"), request(edit, previous_response_id="other"),
              request("initial", edit, "unrelated"), request("initial", edit, previous_response_id="other"),
              request("initial", edit) | {"model": "other"},
              request("initial", edit) | {"stream": False}, {"input": None}]
        for body in no:
            self.assertFalse(sidebar.is_cold_edit_followup(base, body), body)

    def test_opt_in_http_continuation_is_exact_and_single_use(self):
        with HTTPServer(("127.0.0.1", 0), sidebar.preview_response(
                base, "one", "two", files=True, cold_edit=True)) as server:
            server.fixture = Fixture()
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            self.addCleanup(thread.join, timeout=5)
            try:
                def post(body, route="/v1/responses"):
                    conn = http.client.HTTPConnection("127.0.0.1", server.server_port, timeout=3)
                    try:
                        conn.request("POST", route, json.dumps(body))
                        response = conn.getresponse()
                        return response.status, response.read()
                    finally:
                        conn.close()
                edit = sidebar.COLD_EDIT_PROMPT
                self.assertEqual(post(request("initial"))[0], 200)
                self.assertEqual(post(request("initial", "wrong"))[0], 400)
                self.assertEqual(post(request("initial", edit), "/wrong")[0], 404)
                self.assertEqual(server.fixture.receipts, [])
                status, response = post(request("initial", edit))
                self.assertEqual(status, 200)
                self.assertIn(b"resp-cold-edit", response)
                self.assertNotIn(edit.encode(), response)
                self.assertEqual(server.fixture.receipts,
                                 ["cold-edit-prompt-received", "cold-edit-completed-flushed"])
                self.assertEqual(post(request("initial", edit))[0], 409)
                self.assertEqual(len(server.fixture.receipts), 2)
            finally:
                server.shutdown()

    def test_process_witness_refuses_wrong_executable_and_non_pty(self):
        sleep = Path("/usr/bin/sleep")
        with tempfile.TemporaryDirectory() as temporary:
            pid_file = Path(temporary) / "pid"
            master, slave = os.openpty()
            try:
                with subprocess.Popen([sleep, "10"], stdin=slave) as child:
                    try:
                        pid_file.write_text(str(child.pid))
                        witness = sidebar.cli_identity(pid_file, sleep)
                        self.assertEqual(witness[0], child.pid)
                        self.assertEqual(sidebar.cli_identity(pid_file, sleep), witness)
                        with self.assertRaises(RuntimeError):
                            sidebar.cli_identity(pid_file, Path("/usr/bin/true"))
                    finally:
                        child.terminate()
                with subprocess.Popen([sleep, "10"], stdin=subprocess.DEVNULL) as child:
                    try:
                        pid_file.write_text(str(child.pid))
                        with self.assertRaises(RuntimeError):
                            sidebar.cli_identity(pid_file, sleep)
                    finally:
                        child.terminate()
            finally:
                os.close(slave)
                os.close(master)


class SidebarDisplayTests(unittest.TestCase):
    """Exercise the desktop driver's acceptance conditions without an X server."""

    def test_vim_append_must_finish_all_three_fields_before_reading(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "vim-open"
            record = "文 档.rs\n/project\n1\n".encode()
            self.assertFalse(sidebar.vim_record_ready(path))
            for n in (0, 1, len(record) - 1, len(record)):
                path.write_bytes(record[:n])
                self.assertEqual(sidebar.vim_record_ready(path), n == len(record))
                path.write_bytes(record + record[:n])
                self.assertEqual(sidebar.vim_record_ready(path, 2), n == len(record))

    def test_aether_waits_for_the_welcome_card_to_leave_before_focusing_the_pty(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "view.png"
            frames = iter(["black", "welcome", "welcome", "black", "shell"])
            events = []

            def screenshot(_name):
                frame = next(frames)
                events.append(frame)
                image = sidebar.Image.new("L", (1592, 850))
                if frame != "black":
                    image.putpixel((130, 160), 200)
                if frame == "welcome":
                    sidebar.ImageDraw.Draw(image).rectangle((700, 400, 850, 440), fill=220)
                image.save(path)
                return path

            desktop = mock.Mock(app=None)
            desktop.screenshot.side_effect = screenshot
            desktop.key.side_effect = events.append
            desktop.click.side_effect = lambda *_: events.append("focus")
            with mock.patch.object(sidebar.time, "sleep"):
                sidebar.open_aether_terminal(desktop)
            self.assertEqual(events, ["black", "welcome", "ctrl+shift+t",
                                      "welcome", "black", "shell", "focus"])

    def test_hovered_link_requires_a_second_aligned_blue_link(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "reply.png"
            desktop = mock.Mock()
            desktop.screenshot.return_value = path
            for hover, normal, offset, valid in [
                    ((119, 129, 138), (78, 104, 143), 0, True),  # GTK
                    ((217, 229, 239), (137, 180, 250), 0, True),  # WebKit
                    ((217, 229, 239), (217, 229, 239), 0, False),
                    ((217, 229, 239), (137, 180, 250), 6, False)]:
                image = sidebar.Image.new("RGB", (600, 440))
                draw = sidebar.ImageDraw.Draw(image)
                draw.line((100, 130, 249, 130), hover)
                draw.line((100 + offset, 250, 267 + offset, 250), normal)
                image.save(path)
                self.assertEqual(sidebar.file_links(desktop, "reply"),
                                 [(175, 126), (184, 246)] if valid else None)
                self.assertIsNone(sidebar.file_links(desktop, "reply", hovered=1))
                self.assertEqual(bool(sidebar.file_links(desktop, "reply", hovered=0)), valid)

    def test_aether_click_waits_for_the_correct_link_at_the_same_position(self):
        desktop = mock.Mock(app=None, window="55")
        point = (184, 246)
        frames = [None, [(175, 126), (184, 224)], [(175, 126), point]]
        with mock.patch.object(sidebar, "file_links", side_effect=frames) as probe, \
             mock.patch.object(sidebar.time, "sleep"):
            sidebar.click_aether_link(desktop, point, 1)
        self.assertEqual(probe.call_count, 3)
        self.assertEqual(probe.call_args.kwargs["hovered"], 1)
        self.assertEqual(desktop.command.call_args_list, [
            mock.call("xdotool", "mousemove", "--window", "55", "184", "246"),
            mock.call("xdotool", "click", "1")])

    def run_trace(self, *, unmerged=False, copied=False, stale=False, lost=""):
        source = Path("/fixture/文  档.rs")
        first = "[文  档.rs:42-45](/fixture/文%20%20档.rs#L42-L45)"
        second = "[文  档.rs:46-49](/fixture/文%20%20档.rs#L46-L49)"
        merged = "[文  档.rs:42-49](/fixture/文%20%20档.rs#L42-L49)"
        lines = [f"fn example_0{i}() {{}}\n" for i in range(42, 50)]
        code = "\n\n```rust\n" + "".join(lines) + "```"
        portable = "` 文  档.rs:42-49 `" + code
        slot = "` 文  档.rs:46-49 `\n\n```rust\n" + "".join(lines[4:]) + "```"
        trace = iter([
            ("a", None), ("l", first), ("Escape", None), ("y", second),
            ("a", None), ("l", first + "\n" + second), ("0", "File 1 · " + portable),
            ("2", slot), ("9", portable if copied else None), ("2", slot if unmerged else None),
            ("1", portable), ("w", merged + code), ("a", None), ("l", merged + "\n" + second),
            ("9", None), ("l", merged), ("w", None if stale else merged + code),
            ("u", None), ("l", merged if lost == "u" else None),
            ("a", None), ("l", merged + "\n" + second if lost == "ul" else second),
        ])
        desktop = mock.Mock(app=None, env={})
        board = types.SimpleNamespace(stdout=None)

        def key(name):
            expected, copied_text = next(trace)
            self.assertEqual(name, expected)
            if copied_text is not None:
                board.stdout = copied_text

        def read_now(read, label, *_args, **_kwargs):
            result = read()
            if not result:
                raise TimeoutError(label)
            return result

        desktop.key.side_effect = key
        desktop.command.return_value = board
        with (mock.patch.object(sidebar.time, "sleep"),
              mock.patch.object(sidebar, "wait_for", read_now),
              mock.patch.object(sidebar, "file_links", return_value=[(3, 4), (5, 6)]),
              mock.patch.object(sidebar.subprocess, "run",
                                side_effect=lambda *a, **kw: setattr(board, "stdout", kw["input"]))):
            absent = mock.Mock()
            absent.exists.return_value = False
            result = sidebar.check_merge_excerpts(desktop, source, absent, absent)
        desktop.click.assert_called_once_with(5, 6)
        self.assertIsNone(next(trace, None))
        return result

    def test_merge_requires_slot_reuse_and_exact_fresh_exports(self):
        self.assertEqual(self.run_trace()["merged_lines"], [42, 49])
        with self.assertRaisesRegex(RuntimeError, "released slot"):
            self.run_trace(unmerged=True)
        with self.assertRaisesRegex(RuntimeError, "Merging adjacent"):
            self.run_trace(copied=True)
        with self.assertRaisesRegex(TimeoutError, "source after overlap"):
            self.run_trace(stale=True)

    def test_unhandled_drop_and_lost_empty_export_cannot_both_pass(self):
        with self.assertRaisesRegex(RuntimeError, "Dropping the merged excerpt"):
            self.run_trace(lost="u")
        with self.assertRaisesRegex(TimeoutError, "only the second range"):
            self.run_trace(lost="ul")


if __name__ == "__main__":
    unittest.main()
