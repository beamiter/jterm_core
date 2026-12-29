#!/usr/bin/env python3
"""Exercise sidebar continuation, process checks and merge traces without claiming GUI acceptance."""
import http.client
from http.server import BaseHTTPRequestHandler, HTTPServer
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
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


class WorkbenchFrameTests(unittest.TestCase):
    def test_unpainted_frames_and_welcome_cards_are_not_ready_terminals(self):
        for level in (0, 63, 255):
            frame = sidebar.Image.new("L", (1592, 850), level)
            self.assertFalse(sidebar.aether_frame_ready(frame))
            self.assertFalse(sidebar.aether_frame_ready(frame, terminal=True))
        frame = sidebar.Image.new("L", (1592, 850), 25)
        frame.putpixel((200, 150), 235)
        self.assertFalse(sidebar.aether_frame_ready(frame))
        frame.paste(235, (120, 140, 180, 160))
        self.assertTrue(sidebar.aether_frame_ready(frame, terminal=True))
        frame.paste(235, (650, 400, 900, 420))
        self.assertTrue(sidebar.aether_frame_ready(frame))
        self.assertFalse(sidebar.aether_frame_ready(frame, terminal=True))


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
                self.assertNotIn(sidebar.COLD_EDIT_VISIBLE_MARKER.encode(), response)
                self.assertEqual(server.fixture.receipts,
                                 ["cold-edit-prompt-received", "cold-edit-completed-flushed"])
                self.assertEqual(post(request("initial", edit))[0], 409)
                self.assertEqual(len(server.fixture.receipts), 2)
            finally:
                server.shutdown()

    def test_visible_marker_only_appears_in_opt_in_followup(self):
        with HTTPServer(("127.0.0.1", 0), sidebar.preview_response(
                base, "one", "two", files=True, cold_edit=True, cold_edit_visible=True)) as server:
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
                status, response = post(request("initial"))
                self.assertEqual(status, 200)
                self.assertNotIn(sidebar.COLD_EDIT_VISIBLE_MARKER.encode(), response)
                self.assertEqual(post(request("initial", "wrong"))[0], 400)
                self.assertEqual(post(request("initial", edit), "/wrong")[0], 404)
                self.assertEqual(server.fixture.receipts, [])
                status, response = post(request("initial", edit))
                self.assertEqual(status, 200)
                self.assertIn(b"resp-cold-edit", response)
                self.assertNotIn(edit.encode(), response)
                self.assertIn(sidebar.COLD_EDIT_VISIBLE_MARKER.encode(), response)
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

    def test_visible_marker_requires_exact_whole_words_on_one_line(self):
        marker = sidebar.COLD_EDIT_VISIBLE_MARKER
        cases = [(marker, True), ("• " + marker + "\n", True),
                 ("CITRUS ORCHARD", False), ("CITRUS ORCHARD\nVERIFIED", False),
                 ("NOT" + marker, False), (marker + "XYZ", False),
                 (marker.lower(), False), (sidebar.COLD_EDIT_PROMPT, False), ("", False)]
        for ocr, expected in cases:
            with self.subTest(ocr=ocr), mock.patch.object(sidebar.subprocess, "run") as run:
                run.return_value = types.SimpleNamespace(stdout=ocr)
                self.assertEqual(sidebar.visible_followup_marker(Path("private-frame.png")), expected)
                run.assert_called_once_with(
                    ["tesseract", "private-frame.png", "stdout", "-l", "eng", "--psm", "11"],
                    capture_output=True, text=True, check=True, timeout=5)
        with mock.patch.object(sidebar.subprocess, "run", side_effect=subprocess.TimeoutExpired("tesseract", 5)):
            with self.assertRaises(subprocess.TimeoutExpired):
                sidebar.visible_followup_marker(Path("private-frame.png"))

    def test_gtk_profiles_omit_unrecognized_window_settings(self):
        for name in ("anvil", "forge", "ember", "frost"):
            with self.subTest(name=name), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                env = {"XDG_CONFIG_HOME": temporary, "SHELL": "/bin/bash"}
                with mock.patch.object(sidebar.subprocess, "Popen") as launch, \
                        mock.patch.object(sidebar, "direct_children", return_value=[]), \
                        mock.patch.object(sidebar, "cleanup"):
                    with sidebar.native_app(name, name, root, env, root, "chat", "glow"):
                        gtk = name in ("anvil", "forge")
                        self.assertEqual("--no-restore" in launch.call_args.args[0], gtk)
                        config = (root / name / "config.toml").read_text()
                        for key in ("initial_width", "initial_height", "restore_session", "ui_scale"):
                            self.assertEqual(key in config, not gtk)
                        self.assertIn('terminal_mode = "chat"', config)

    def test_aether_fixture_uses_a_plain_shell_independently_of_the_installed_jsh(self):
        for requested in (None, "block"):
            with self.subTest(requested=requested), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                env = {"XDG_CONFIG_HOME": temporary, "SHELL": str(root / "fixture-shell")}
                if requested:
                    env["AETHER_STARTUP"] = requested
                with mock.patch.object(sidebar.subprocess, "Popen") as launch, \
                        mock.patch.object(sidebar, "direct_children", return_value=[]), \
                        mock.patch.object(sidebar, "cleanup"):
                    with sidebar.native_app("aether", "aether", root, env, root, "block", "wgpu"):
                        self.assertEqual(launch.call_args.kwargs["env"]["AETHER_STARTUP"],
                                         requested or "terminal")
                self.assertEqual(env.get("AETHER_STARTUP"), requested)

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
                    image.paste(200, (130, 160, 150, 170))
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

    def test_x11_types_leading_exclusions_as_text(self):
        desktop = sidebar.NativeWindow.__new__(sidebar.NativeWindow)
        desktop.command = mock.Mock()
        desktop.type("-scheme:https,typo", delay="28")
        desktop.command.assert_called_once_with("xdotool", "type", "--clearmodifiers", "--delay",
                                                "28", "--", "-scheme:https,typo")

    def test_aether_click_waits_for_the_correct_link_at_the_same_position(self):
        desktop = sidebar.NativeWindow.__new__(sidebar.NativeWindow)
        desktop.app, desktop.window, desktop.command = None, "55", mock.Mock()
        point = (184, 246)
        frames = [None, [(175, 126), (184, 224)], [(175, 126), point]]
        with mock.patch.object(sidebar, "file_links", side_effect=frames) as probe, \
             mock.patch.object(sidebar.time, "sleep"):
            sidebar.click_file_link(desktop, point, 1, hover=sidebar.file_link_hover("x11", "aether", True))
        self.assertEqual(probe.call_count, 3)
        self.assertEqual(probe.call_args.kwargs["hovered"], 1)
        self.assertEqual(desktop.command.call_args_list, [
            mock.call("xdotool", "mousemove", "--window", "55", "184", "246"),
            mock.call("xdotool", "click", "1")])

    def test_wayland_click_uses_window_coordinates_without_motion_while_pressed(self):
        desktop = sidebar.WaylandWindow.__new__(sidebar.WaylandWindow)
        desktop.display = {"x": 3, "y": 5}
        desktop.rectangle = mock.Mock(return_value={"x": 11, "y": 13})
        desktop.send_pointer = mock.Mock()
        with mock.patch.object(sidebar.time, "sleep"):
            desktop.click(184, 246)
        self.assertEqual(desktop.send_pointer.call_args_list, [
            mock.call(phase, 192, 254) for phase in ("move", "click")])

    def test_wayland_hover_keeps_the_software_cursor_above_the_measured_underline(self):
        desktop = mock.Mock(spec=sidebar.WaylandWindow, app=None)
        links = [(175, 126), (184, 246)]
        with mock.patch.object(sidebar, "file_links", return_value=links) as probe:
            hover = sidebar.file_link_hover("wayland", "aether", True)
            sidebar.click_file_link(desktop, links[1], 1, hover=hover)
        probe.assert_called_once_with(desktop, "hover-1", hovered=1)
        self.assertEqual(desktop.method_calls, [mock.call.move(184, 239), mock.call.press_release(184, 239)])

    def test_wayland_native_renderers_accept_two_blue_links_without_waiting_for_a_white_underline(self):
        links = [(483, 279), (492, 415)]
        for frontend in ("forge", "anvil", "ember", "frost"):
            for merge in (False, True):
                desktop = mock.Mock(spec=sidebar.WaylandWindow)
                hover = sidebar.file_link_hover("wayland", frontend, merge)
                with mock.patch.object(sidebar, "file_links") as probe:
                    for index, point in enumerate(links):
                        sidebar.click_file_link(desktop, point, index, hover=hover)
                probe.assert_not_called()
                self.assertEqual(desktop.method_calls, [
                    mock.call.click(483, 279), mock.call.click(492, 415)])

    def test_wayland_second_excerpt_needs_stable_changed_code_after_one_click(self):
        desktop = mock.Mock(spec=sidebar.WaylandWindow, app=None)
        with tempfile.TemporaryDirectory() as folder:
            def frame(name, shift, background=23):
                path = Path(folder) / name
                image = sidebar.Image.new("L", (500, 300), background)
                draw = sidebar.ImageDraw.Draw(image)
                for y in range(95, 150, 10):
                    if shift is None:
                        break
                    draw.rectangle((370, y, 440, y + 2), fill=180)
                    draw.rectangle((445 + shift, y, 448 + shift, y + 2), fill=220)
                image.save(path)
                return path

            blank = frame("empty.png", None)
            first = frame("first.png", 0)
            shade = frame("shade.png", 0, background=59)
            second = frame("second.png", 6)
            frames = [blank, first, first, shade, blank, second, first, second, second]
            desktop.screenshot.side_effect = frames
            with mock.patch.object(sidebar.time, "sleep"):
                sidebar.select_adjacent_excerpt(desktop, (492, 415), hover=False)
            desktop.click.assert_called_once_with(492, 415)
            self.assertEqual(desktop.screenshot.call_count, len(frames))

    def test_draft_wait_restarts_on_new_text_but_ignores_the_blinking_caret(self):
        desktop = mock.Mock(spec=sidebar.WaylandWindow)
        desktop.app = None
        with tempfile.TemporaryDirectory() as folder:
            def frame(name, letters, caret):
                path = Path(folder) / name
                image = sidebar.Image.new("RGB", (100, 60), (45, 51, 58))
                for x in range(letters):
                    image.putpixel((30 + x, 45), (215, 223, 230))
                if caret:
                    image.putpixel((30 + letters, 45), (154, 198, 255))
                image.save(path)
                return path

            first = frame("partial.png", 4, True)
            final = frame("final.png", 8, True)
            blink = frame("blink.png", 8, False)
            desktop.screenshot.side_effect = [first, final, blink, final]
            # Fake time only between observations, not during image loading.
            now = iter([0, .4, .8, 1.2])
            def observe(predicate, *args, **kwargs):
                self.assertEqual([predicate() for _ in range(4)], [False, False, False, True])
            with mock.patch.object(sidebar, "wait_for", side_effect=observe), \
                 mock.patch.object(sidebar.time, "monotonic", side_effect=now):
                sidebar.wait_for_draft(desktop)

    def test_wayland_vim_append_uses_the_uppercase_keysym_and_shortcuts_keep_modifiers(self):
        desktop = sidebar.WaylandWindow.__new__(sidebar.WaylandWindow)
        desktop.command = mock.Mock()
        desktop.key("shift+a")
        desktop.key("ctrl+shift+t")
        self.assertEqual(desktop.command.call_args_list, [
            mock.call("wtype", "-s", "250", "-d", "15", "--", "A"),
            mock.call("wtype", "-s", "250", "-M", "ctrl", "-M", "shift", "-k", "t",
                      "-m", "shift", "-m", "ctrl", "-s", "50")])

    def test_sidebar_chords_use_one_wayland_device_and_release_ctrl_before_the_suffix(self):
        desktop = mock.Mock(spec=sidebar.WaylandWindow)
        with mock.patch.object(sidebar.time, "sleep") as pause:
            sidebar.sidebar_chord(desktop, "t", .25)
            sidebar.sidebar_chord(desktop, "c", .2)
        desktop.key.assert_not_called()
        self.assertEqual(desktop.command.call_args_list, [
            mock.call("wtype", "-s", "250", "-M", "ctrl", "-k", "x", "-m", "ctrl",
                      "-s", delay, "-k", key, "-s", "50")
            for delay, key in (("250", "t"), ("200", "c"))
        ])
        self.assertEqual(pause.call_args_list, [mock.call(.25), mock.call(.2)])

    def test_x11_sidebar_chord_keeps_both_key_delays(self):
        desktop = mock.Mock(spec=sidebar.NativeWindow)
        with mock.patch.object(sidebar.time, "sleep") as pause:
            sidebar.sidebar_chord(desktop, "t", .25)
        self.assertEqual(desktop.key.call_args_list, [mock.call("ctrl+x"), mock.call("t")])
        self.assertEqual(pause.call_args_list, [mock.call(.25), mock.call(.25)])

    def test_wayland_file_cases_start_one_private_desktop_for_all_requested_hosts(self):
        tool = Path("/usr/bin/true").resolve()
        for option in ("--enter-files", "--cold-edit-files", "--collection", "--merge-excerpts",
                       "--html-preview"):
            with self.subTest(option=option), tempfile.TemporaryDirectory() as tmp:
                output = Path(tmp).resolve() / "evidence"
                args = ["sidebar", "--output", str(output), "--backend", "wayland", option,
                        "--pointer-client", str(tool), "--codex", str(tool), f"forge={tool}", f"frost={tool}"]
                seat = mock.MagicMock()
                libc = mock.Mock()
                libc.prctl.return_value = 0

                def check(*_args, **kwargs):
                    seat.session.return_value.__enter__.assert_called_once()
                    seat.session.return_value.__exit__.assert_not_called()
                    self.assertEqual(kwargs["backend"], "wayland")
                    self.assertEqual(kwargs["pointer_client"], tool)
                    return {"pid": 123, "window": 42}

                with (mock.patch.object(sys, "argv", args),
                      mock.patch.dict(sys.modules, native_wayland_desktop=seat),
                      mock.patch.object(sidebar.shutil, "which", return_value=str(tool)),
                      mock.patch.object(sidebar.ctypes, "CDLL", return_value=libc),
                      mock.patch.object(os, "umask"), mock.patch.object(sidebar, "load_fixture"),
                      mock.patch.object(subprocess, "check_output", return_value="codex fixture"),
                      mock.patch.object(sidebar, "check_files", side_effect=check) as files,
                      mock.patch("builtins.print")):
                    self.assertEqual(sidebar.main(), 0)
                seat.session.assert_called_once_with(output, tool)
                seat.session.return_value.__exit__.assert_called_once()
                self.assertEqual(files.call_count, 2)
                summary = json.loads((output / "summary.json").read_text())
                self.assertEqual(summary["backend"], "wayland")
                self.assertEqual(summary["frontends"]["forge"]["window"], 42)
                self.assertEqual(summary["frontends"]["frost"]["pid"], 123)

    def test_clipboard_reads_exact_utf8_bytes_and_never_falls_back_to_another_display(self):
        for window, write, read in [
                (sidebar.WaylandWindow, "wl-copy", ["wl-paste", "--no-newline", "--type", "text"]),
                (sidebar.NativeWindow, "xclip", ["xclip", "-selection", "clipboard", "-o"])]:
            desktop = window.__new__(window)
            desktop.env = {"HOME": "fixture"}
            text = "文  档.rs\r\n多行"
            with mock.patch.object(subprocess, "run") as command:
                sidebar.write_clipboard(desktop, text)
                self.assertEqual(command.call_args.args[0][0], write)
                self.assertEqual(command.call_args.kwargs["input"], text.encode())
                self.assertIs(command.call_args.kwargs["env"], desktop.env)
                command.return_value = subprocess.CompletedProcess([], 0, stdout=text.encode())
                self.assertEqual(sidebar.read_clipboard(desktop), text)
                self.assertEqual(command.call_args.args[0], read)
                command.return_value = subprocess.CompletedProcess([], 1)
                self.assertIsNone(sidebar.read_clipboard(desktop))
                self.assertEqual(command.call_count, 3)

    def test_cleanup_reaps_test_children_without_stopping_the_private_seat(self):
        app = mock.Mock(pid=100)
        with mock.patch.object(sidebar, "direct_children", side_effect=[[101, 102, 103], [101, 102]]), \
             mock.patch.object(os, "killpg"), mock.patch.object(os, "kill") as stop, \
             mock.patch.object(os, "waitpid", return_value=(0, 0)) as reap:
            sidebar.cleanup(app, {101, 102})
        reap.assert_called_once_with(103, os.WNOHANG)
        stop.assert_called_once_with(103, sidebar.signal.SIGTERM)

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
        with (mock.patch.object(sidebar.time, "sleep"),
              mock.patch.object(sidebar, "wait_for", read_now),
              mock.patch.object(sidebar, "file_links", return_value=[(3, 4), (5, 6)]),
              mock.patch.object(sidebar, "read_clipboard", side_effect=lambda _: board.stdout),
              mock.patch.object(sidebar, "write_clipboard",
                                side_effect=lambda _, text: setattr(board, "stdout", text))):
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
