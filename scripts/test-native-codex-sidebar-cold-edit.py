#!/usr/bin/env python3
"""Exercise the opt-in continuation and process witness without claiming GUI acceptance."""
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


if __name__ == "__main__":
    unittest.main()
