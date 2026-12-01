#!/usr/bin/env python3
"""Pure relay regressions; these deliberately make no AF_UNIX/runtime claim."""
import copy
import importlib.util
import json
import os
from pathlib import Path
import struct
import tempfile
import threading
import unittest
from unittest.mock import Mock, patch


SPEC = importlib.util.spec_from_file_location("creation_relay", Path(__file__).with_name("relay.py"))
relay = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(relay)


def wire(value, kind="newline"):
    body = json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()
    return struct.pack("!I", len(body)) + body if kind == "length" else body + b"\n"


BINDING = {"operation_id": "operation-original", "origin_revision": 9007199254740993,
           "origin_host_id": "anvil-original", "project_id": "project-original"}
SAVE = {"Command": {"version": 2, "command": {"SaveEvaDraft": {"draft": {
    "namespace": "anvil", "task": {"id": "task-original", "eva_handoff": BINDING}}}}}}
NATIVE = {"snapshot": {"id": "workspace-original", "namespace": "anvil", "incarnation": "boot-original",
                       "sequence": 1, "saved_draft": False, "live": False, "preparing": False,
                       "task": {"id": "task-original", "eva_handoff": BINDING, "status": "created"}},
          "control": None}
REPLY = {"Reply": {"Ok": {"Native": NATIVE}}}
HANDOFF = {"type": "agent_handoff", "handoff": {"operation_id": "operation-original",
           "context": {"revision": 9007199254740993}, "title": "真实草稿", "goal": "review only"}}


class Stream:
    def __init__(self, chunks=()):
        self.chunks = list(chunks)
        self.sent = bytearray()
        self.closed = False

    def recv(self, maximum):
        if not self.chunks:
            return b""
        current = self.chunks.pop(0)
        if len(current) > maximum:
            self.chunks.insert(0, current[maximum:])
        return current[:maximum]

    def sendall(self, value):
        self.sent.extend(value)

    def close(self):
        self.closed = True


class MemoryEvents:
    def __init__(self):
        self.rows = []

    def emit(self, event, **fields):
        row = {"event_id": len(self.rows) + 1, "event": event, **fields}
        self.rows.append(row)
        return row


def server_for(reply=REPLY, gate=None):
    """Use the real Workspace forwarding method with scripted byte streams."""
    server = object.__new__(relay.Server)
    server.lock = threading.RLock()
    server.stop = threading.Event()
    server.gate = {"mode": gate, "operation_id": "operation-original"} if gate else None
    server.gate_seen = False
    server.gate_release = threading.Event()
    server.config = {"hold_seconds": .001, "driver_pid": os.getpid() + 10000}
    server.events = MemoryEvents()
    server.gui = {"pid": 44}
    server.backend_identity = {"pid": 33}
    server.upstream = Path("/private/test/upstream.sock")
    backend = Stream([wire(reply)])
    server.connect = Mock(return_value=(backend, {"pid": 33}))
    server.close_upstream = Mock(side_effect=lambda stream: stream.close())
    return server, backend


class FramingTests(unittest.TestCase):
    def test_both_protocols_preserve_fragmented_and_coalesced_original_bytes(self):
        for kind in ("newline", "length"):
            original = [wire(HANDOFF, kind), wire({"message": "space  and 中文", "n": 2**63}, kind)]
            for width in (1, 3, 7, 65536):
                parser, result = relay.Frames(kind), []
                data = b"".join(original)
                for offset in range(0, len(data), width):
                    result.extend(parser.feed(data[offset:offset + width]))
                parser.finish()
                self.assertEqual(result, original)

    def test_newline_preserves_noncanonical_json_spacing_and_crlf(self):
        raw = b' { "revision" : 9007199254740993, "text": "x" }\r\n'
        self.assertEqual(relay.Frames("newline").feed(raw), [raw])
        self.assertEqual(relay.packet(raw, "newline")["revision"], 9007199254740993)

    def test_oversize_zero_and_truncated_frames_are_rejected(self):
        for raw in (struct.pack("!I", 0), struct.pack("!I", relay.EVA_LIMIT + 1)):
            with self.assertRaises(ValueError):
                relay.Frames("length").feed(raw)
        with self.assertRaises(ValueError):
            relay.Frames("newline", limit=4).feed(b"abcde\n")
        for kind, raw in (("length", b"\0\0\0\x05a"), ("newline", b"{}")):
            parser = relay.Frames(kind)
            parser.feed(raw)
            with self.assertRaises(ValueError):
                parser.finish()

    def test_duplicate_json_keys_are_not_evidence(self):
        with self.assertRaises(ValueError):
            relay.decode(b'{"type":"ok","type":"error"}')

    def test_workspace_reader_does_not_parse_or_lose_opaque_attachment_tail(self):
        first, tail = relay.read_line(Stream([b'{"Attach":true}\n\xff\x00terminal\n']))
        self.assertEqual(first, b'{"Attach":true}\n')
        self.assertEqual(tail, b"\xff\x00terminal\n")


class SaveBoundaryTests(unittest.TestCase):
    def test_before_forward_timeout_does_not_send_save_or_success(self):
        server, backend = server_for(gate="before_forward")
        client = Stream([wire(SAVE)])
        with self.assertRaisesRegex(RuntimeError, "nothing was automatically released"):
            server.workspace(client, {"pid": 44}, 1)
        self.assertEqual(backend.sent, b"")
        self.assertEqual(client.sent, b"")
        self.assertEqual(server.events.rows[-1]["event"], "workspace_gate_held")

    def test_after_success_timeout_forwards_save_once_but_withholds_reply(self):
        server, backend = server_for(gate="after_success_reply")
        client = Stream([wire(SAVE)])
        with self.assertRaisesRegex(RuntimeError, "nothing was automatically released"):
            server.workspace(client, {"pid": 44}, 1)
        self.assertEqual(backend.sent, wire(SAVE))
        self.assertEqual(client.sent, b"")
        held = server.events.rows[-1]
        self.assertEqual((held["event"], held["workspace_id"]), ("workspace_gate_held", "workspace-original"))
        self.assertTrue(any(row.get("success") for row in server.events.rows if row["event"] == "workspace_save_reply"))

    def test_explicit_release_forwards_original_reply_exactly_once(self):
        server, backend = server_for(gate="after_success_reply")
        server.gate_release.set()
        client = Stream([wire(SAVE)])
        server.workspace(client, {"pid": 44}, 1)
        self.assertEqual(backend.sent, wire(SAVE))
        self.assertEqual(client.sent, wire(REPLY))
        self.assertTrue(backend.closed)

    def test_error_reply_is_forwarded_and_never_held_as_success(self):
        error = {"Reply": {"Err": "binding already exists"}}
        server, backend = server_for(reply=error, gate="after_success_reply")
        client = Stream([wire(SAVE)])
        server.workspace(client, {"pid": 44}, 1)
        self.assertEqual(client.sent, wire(error))
        self.assertFalse(server.gate_seen)
        self.assertEqual(backend.sent, wire(SAVE))

    def test_foreign_gui_and_wrong_operation_never_forward_save(self):
        for peer_pid, operation in ((55, "operation-original"), (44, "other-operation")):
            server, backend = server_for(gate="before_forward")
            server.gate["operation_id"] = operation
            client = Stream([wire(SAVE)])
            with self.assertRaises(ValueError):
                server.workspace(client, {"pid": peer_pid}, 1)
            self.assertEqual(backend.sent, b"")

    def test_success_requires_exact_binding_task_namespace_and_unstarted_state(self):
        identity = relay.save_identity(SAVE)
        for target, name, replacement in (
            ("snapshot", "namespace", "another-project"), ("task", "id", "different-task"),
            ("task", "eva_handoff", {**BINDING, "operation_id": "old-operation"}),
            ("task", "status", "completed"), ("snapshot", "live", True),
            ("snapshot", "preparing", True), ("snapshot", "saved_draft", True),
            ("native", "control", {"lease": "must-not-be-granted"}),
        ):
            with self.subTest(target=target, name=name):
                changed = copy.deepcopy(REPLY)
                native = changed["Reply"]["Ok"]["Native"]
                obj = native if target == "native" else native["snapshot"]
                if target == "task":
                    obj = obj["task"]
                obj[name] = replacement
                with self.assertRaises(ValueError):
                    relay.successful_draft(changed, identity)

    def test_aether_native_save_requires_saved_draft_true(self):
        command = copy.deepcopy(SAVE)
        commands = command["Command"]["command"]
        commands["SaveNativeDraft"] = commands.pop("SaveEvaDraft")
        identity = relay.save_identity(command)
        with self.assertRaises(ValueError):
            relay.successful_draft(REPLY, identity)
        reply = copy.deepcopy(REPLY)
        reply["Reply"]["Ok"]["Native"]["snapshot"]["saved_draft"] = True
        self.assertIsNotNone(relay.successful_draft(reply, identity))

    def test_plain_unbound_draft_cannot_be_an_eva_gate(self):
        command = copy.deepcopy(SAVE)
        command["Command"]["command"]["SaveEvaDraft"]["draft"]["task"]["eva_handoff"] = None
        with self.assertRaisesRegex(ValueError, "not an Eva-bound"):
            relay.save_identity(command)

    def test_gui_identity_cannot_be_the_driver_or_relay(self):
        server, _ = server_for()
        server.gui = None
        for pid in (os.getpid(), server.config["driver_pid"]):
            with self.assertRaisesRegex(ValueError, "separate from relay and driver"):
                server.control({"action": "set_gui", "pid": pid, "start_ticks": 1})

    def test_closed_descriptor_races_are_ignored_only_after_shutdown(self):
        for phase in ("connection", "accept"):
            for stopping in (False, True):
                with self.subTest(phase=phase, stopping=stopping):
                    server, _ = server_for()
                    client = Stream()
                    server.failed = False
                    server.connections = {client}
                    server.eva_connections = {}

                    def closed_descriptor(*_):
                        if stopping:
                            server.stop.set()
                        raise ValueError("file descriptor cannot be a negative integer (-1)")

                    if phase == "connection":
                        server.connection(closed_descriptor, client, {"pid": 44}, 1)
                    else:
                        listener = Mock()
                        listener.accept.return_value = (client, None)
                        with patch.object(relay, "peer", side_effect=closed_descriptor):
                            server.accept(listener, "workspace")
                    self.assertTrue(client.closed)
                    self.assertEqual(server.failed, not stopping)
                    self.assertEqual(sum(row["event"] == "relay_error" for row in server.events.rows), int(not stopping))


class EvidenceAndReplayTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.root.chmod(0o700)
        self.events = relay.Events(self.root)
        self.addCleanup(self.events.stream.close)
        self.original = wire(HANDOFF, "length")
        self.row = self.events.emit("eva_frame", frame=self.original, direction="server",
                                    kind="agent_handoff", action="forward")
        self.client = object.__new__(relay.CreationRelay)
        self.client.root = self.root
        self.client._call = Mock(return_value={"replayed": True})

    def test_replay_preserves_captured_bytes_and_ignores_partial_event_tail(self):
        with (self.root / "events.jsonl").open("ab") as stream:
            stream.write(b'{"event_id":2,')
        self.assertEqual(self.client.replay_handoff(self.row), {"replayed": True})
        call = self.client._call.call_args
        self.assertEqual(relay.base64.b64decode(call.kwargs["frame_base64"]), self.original)
        self.assertEqual(call.kwargs["source"]["frame_sha256"], relay.sha(self.original))

    def test_replay_rejects_modified_frame_and_duplicate_source_event(self):
        (self.root / self.row["frame_file"]).write_bytes(self.original + b"x")
        with self.assertRaisesRegex(ValueError, "artifact changed"):
            self.client.replay_handoff(self.row)
        (self.root / self.row["frame_file"]).write_bytes(self.original)
        with (self.root / "events.jsonl").open("a") as stream:
            stream.write(json.dumps(self.row) + "\n")
        with self.assertRaisesRegex(ValueError, "absent or duplicated"):
            self.client.replay_handoff(self.row)
        self.client._call.assert_not_called()

    def test_replay_rejects_client_created_receipts_and_multiple_frames(self):
        created = {"type": "agent_handoff_receipt", "operation_id": "operation-original",
                   "outcome": {"outcome": "task_created", "agent_task_id": "task-original"}}
        for raw in (wire(created, "length"), self.original + self.original):
            with self.assertRaises(ValueError):
                relay.exact_handoff(raw)
        foreign = {**self.row, "direction": "client"}
        with self.assertRaises(ValueError):
            self.client.replay_handoff(foreign)

    def test_replay_rejects_artifact_directory_escape(self):
        self.events.stream.close()
        row = {**self.row, "frame_file": "../outside.bin"}
        (self.root / "events.jsonl").write_text(json.dumps(row) + "\n")
        with self.assertRaisesRegex(ValueError, "invalid replay artifact path"):
            self.client.replay_handoff(row)
        self.client._call.assert_not_called()

    def test_commit_trace_requires_one_real_row_and_monotonic_timing(self):
        server = object.__new__(relay.Server)
        path = self.root / "backend.log"
        server.config = {"commit_log": str(path)}
        server.events = self.events
        record = {"task_id": "task-original", "clock": "CLOCK_MONOTONIC",
                  "before_ns": 100, "after_ns": 101, "incarnation": "boot-original", "sequence": 1}
        line = "JTERM_WORKSPACE_NATIVE_COMMIT " + json.dumps(record) + "\n"
        path.write_text(line)
        self.assertEqual(server.commits("task-original"), record)
        path.write_text(line * 2)
        with self.assertRaisesRegex(ValueError, "expected one real"):
            server.commits("task-original")
        path.write_text(line.replace('"after_ns": 101', '"after_ns": 99'))
        with self.assertRaisesRegex(ValueError, "malformed"):
            server.commits("task-original")

    def test_restore_only_exact_original_and_proxy_inodes(self):
        # Regular files stand in for socket inodes only in this pure test.
        # The live function additionally requires the filesystem socket type.
        public, upstream = self.root / "host.sock", self.root / "moved.sock"
        public.write_bytes(b"proxy")
        upstream.write_bytes(b"backend")

        def identity(path):
            info = Path(path).lstat()
            return {"device": info.st_dev, "inode": info.st_ino}

        receipt = {"public": str(public), "upstream": str(upstream),
                   "backend_inode": identity(upstream), "proxy_inode": identity(public)}
        # Keep the proxy inode allocated: unlink/recreate can reuse it immediately
        # on some filesystems and would not construct a foreign identity.
        public.rename(self.root / "retired-proxy.sock")
        public.symlink_to(self.root / "absent-target")
        self.assertNotEqual(identity(public), receipt["proxy_inode"])
        with patch.object(relay, "socket_identity", identity):
            with self.assertRaisesRegex(ValueError, "foreign socket"):
                relay.restore_socket(receipt)
        self.assertTrue(public.is_symlink())
        self.assertTrue(upstream.exists())
        public.unlink()
        with patch.object(relay, "socket_identity", identity):
            self.assertTrue(relay.restore_socket(receipt))
            self.assertTrue(relay.restore_socket(receipt))
        self.assertEqual(public.read_bytes(), b"backend")
        self.assertFalse(upstream.exists())


if __name__ == "__main__":
    unittest.main(verbosity=2)
