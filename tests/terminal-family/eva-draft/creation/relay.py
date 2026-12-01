#!/usr/bin/env python3
"""Private, per-GUI transport faults for actual Eva draft creation tests.

The relay is a separate process. The services see that process's SO_PEERCRED,
not the GUI's. It records both identities and exits on GUI/driver death. No
runtime success, persistence, or native owner identity is synthesized here.
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import select
import signal
import socket
import stat
import struct
import subprocess
import sys
import threading
import time
import uuid

WORKSPACE_LIMIT = 12 * 1024 * 1024
EVA_LIMIT = 65536
CONTROL_LIMIT = 256 * 1024
MODES = {"before_forward", "after_success_reply"}
READ_ONLY = {"InspectNative", "InspectEvaHandoff", "InspectEvaHandoffByOperation", "NativeCatalog"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "duplicate JSON key")
        result[key] = value
    return result


def decode(data):
    return json.loads(data, object_pairs_hook=unique_object)


class Frames:
    """Incremental framing only; returned bytes include the original framing."""

    def __init__(self, kind, limit=None):
        require(kind in {"newline", "length"}, "unsupported framing")
        self.kind = kind
        self.limit = limit or (WORKSPACE_LIMIT if kind == "newline" else EVA_LIMIT)
        self.pending = bytearray()

    def feed(self, data):
        self.pending.extend(data)
        out = []
        while self.pending:
            if self.kind == "newline":
                end = self.pending.find(b"\n")
                if end < 0:
                    require(len(self.pending) < self.limit, "oversized unterminated Workspace frame")
                    break
                length = end + 1
                require(length <= self.limit, "oversized Workspace frame")
            else:
                if len(self.pending) < 4:
                    break
                body = struct.unpack("!I", self.pending[:4])[0]
                require(0 < body <= self.limit, "invalid Eva frame length")
                length = body + 4
                if len(self.pending) < length:
                    break
            out.append(bytes(self.pending[:length]))
            del self.pending[:length]
        return out

    def finish(self):
        require(not self.pending, "truncated original frame")


def packet(frame, kind):
    return decode(frame[4:] if kind == "length" else frame)


def read_line(stream, limit=WORKSPACE_LIMIT):
    """Read one original Workspace frame without consuming an opaque tail."""
    pending = bytearray()
    while True:
        part = stream.recv(min(65536, limit - len(pending)))
        if not part:
            raise EOFError("peer closed before a complete Workspace frame")
        pending.extend(part)
        index = pending.find(b"\n")
        if index >= 0:
            return bytes(pending[:index + 1]), bytes(pending[index + 1:])
        require(len(pending) < limit, "oversized Workspace frame")


def process_identity(pid):
    require(type(pid) is int and pid > 0, "invalid PID")
    root = Path(f"/proc/{pid}")
    fields = (root / "stat").read_text().rsplit(") ", 1)[1].split()
    with (root / "exe").open("rb") as stream:
        executable_sha = hashlib.file_digest(stream, "sha256").hexdigest()
    return {"pid": pid, "start_ticks": int(fields[19]),
            "exe": os.readlink(root / "exe"), "exe_sha256": executable_sha}


def peer(stream):
    pid, uid, gid = struct.unpack("3i", stream.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
    require(uid == os.geteuid() and pid > 0, "foreign Unix peer")
    return {"pid": pid, "uid": uid, "gid": gid}


def private_dir(path):
    path = Path(path)
    require(path.is_absolute(), "private directory must be absolute")
    info = path.lstat()
    require(stat.S_ISDIR(info.st_mode) and info.st_uid == os.geteuid()
            and stat.S_IMODE(info.st_mode) == 0o700, "directory must be owned, nonsymlink, mode 0700")


def socket_identity(path):
    info = Path(path).lstat()
    require(stat.S_ISSOCK(info.st_mode) and info.st_uid == os.geteuid()
            and stat.S_IMODE(info.st_mode) == 0o600, "socket must be owned, nonsymlink, mode 0600")
    return {"device": info.st_dev, "inode": info.st_ino}


def restore_socket(receipt):
    """Restore only the exact moved backend inode; never replace foreign state."""
    public, upstream = Path(receipt["public"]), Path(receipt["upstream"])
    private_dir(public.parent)
    if not os.path.lexists(upstream):
        require(socket_identity(public) == receipt["backend_inode"], "backend socket not restored")
        return True
    require(socket_identity(upstream) == receipt["backend_inode"], "upstream socket identity changed")
    if os.path.lexists(public):
        require(socket_identity(public) == receipt["proxy_inode"], "refusing to replace a foreign socket")
        public.unlink()
    upstream.rename(public)
    require(socket_identity(public) == receipt["backend_inode"], "socket restoration mismatch")
    return True


def save_identity(value):
    command = value.get("Command", {}).get("command") if isinstance(value, dict) else None
    if not isinstance(command, dict) or len(command) != 1:
        return None
    kind = next(iter(command))
    if kind not in {"SaveEvaDraft", "SaveNativeDraft"}:
        return None
    draft = command[kind]["draft"]
    task = draft["task"]
    binding = task.get("eva_handoff")
    require(isinstance(draft["namespace"], str) and len(draft["namespace"]) <= 8192, "invalid namespace")
    require(isinstance(task["id"], str) and len(task["id"]) <= 128, "invalid task identity")
    require(isinstance(binding, dict) and isinstance(binding.get("operation_id"), str)
            and 0 < len(binding["operation_id"]) <= 512, "Save is not an Eva-bound draft")
    return {"command": kind, "namespace": draft["namespace"], "task_id": task["id"],
            "binding": binding}


def successful_draft(value, identity):
    native = value.get("Reply", {}).get("Ok", {}) if isinstance(value, dict) else None
    native = native.get("Native") if isinstance(native, dict) else None
    if not isinstance(native, dict):
        return None
    snapshot = native.get("snapshot", {})
    task = snapshot.get("task", {})
    require(task.get("id") == identity["task_id"]
            and snapshot.get("namespace") == identity["namespace"]
            and task.get("eva_handoff") == identity["binding"]
            and task.get("status") == "created"
            and snapshot.get("saved_draft") is (identity["command"] == "SaveNativeDraft")
            and native.get("control") is None
            and snapshot.get("live") is False and snapshot.get("preparing") is False,
            "Save success did not describe the exact unstarted draft")
    require(isinstance(snapshot.get("id"), str), "Save response lacks Workspace identity")
    return native


def exact_handoff(frame):
    frames = Frames("length")
    values = frames.feed(frame)
    frames.finish()
    require(len(values) == 1 and values[0] == frame, "replay needs one original frame")
    value = packet(frame, "length")
    require(isinstance(value, dict) and value.get("type") == "agent_handoff"
            and isinstance(value.get("handoff"), dict), "only AgentHandoff replies may be replayed")
    return value


class Events:
    def __init__(self, root):
        self.root = root
        self.lock = threading.Lock()
        self.sequence = 0
        (root / "frames").mkdir(mode=0o700)
        self.stream = (root / "events.jsonl").open("x", buffering=1)
        os.chmod(root / "events.jsonl", 0o600)

    def emit(self, event, *, frame=None, **values):
        with self.lock:
            self.sequence += 1
            row = {"event_id": self.sequence, "event": event, "monotonic_ns": time.monotonic_ns(),
                   "relay_pid": os.getpid(), **values}
            if frame is not None:
                name = f"frames/{self.sequence:06d}.bin"
                descriptor = os.open(self.root / name, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
                with os.fdopen(descriptor, "wb") as stream:
                    stream.write(frame)
                    stream.flush()
                    os.fsync(stream.fileno())
                row.update(frame_file=name, frame_sha256=sha(frame), frame_bytes=len(frame))
            self.stream.write(json.dumps(row, ensure_ascii=False) + "\n")
            self.stream.flush()
            os.fsync(self.stream.fileno())
            return row


class Server:
    def __init__(self, config):
        self.config = config
        self.root = Path(config["output_dir"])
        private_dir(self.root)
        self.events = Events(self.root)
        self.public = Path(config["workspace_socket"])
        self.upstream = self.public.with_name("eva-up-" + uuid.uuid4().hex[:8] + ".sock")
        self.eva_backend = Path(config["eva_socket"])
        self.eva_public = self.root / "eva.sock"
        self.eva_inode = None
        self.stop = threading.Event()
        self.lock = threading.RLock()
        self.connections = set()
        self.eva_connections = {}
        self.next_connection = 0
        self.gui = None
        self.gui_fd = None
        self.driver_fd = os.pidfd_open(config["driver_pid"])
        self.gate = None
        self.gate_seen = False
        self.gate_release = threading.Event()
        self.receipt = None
        self.listeners = []
        self.threads = []
        self.failed = False
        self.started = time.monotonic()

    def fatal(self, error):
        self.failed = True
        self.events.emit("relay_error", error=str(error))
        self.stop.set()

    def spawn(self, target, *args):
        with self.lock:
            if self.stop.is_set():
                return False
            thread = threading.Thread(target=target, args=args, daemon=True)
            self.threads.append(thread)
            thread.start()
            return True

    def listener(self, path):
        require(len(os.fsencode(path)) < 108, "Unix socket path exceeds Linux limit")
        stream = socket.socket(socket.AF_UNIX)
        try:
            stream.bind(str(path))
            path.chmod(0o600)
            stream.listen(16)
            stream.settimeout(.1)
        except BaseException:
            stream.close()
            raise
        self.listeners.append(stream)
        return stream

    def connect(self, path):
        stream = socket.socket(socket.AF_UNIX)
        stream.settimeout(2)
        try:
            stream.connect(str(path))
            credentials = peer(stream)
            with self.lock:
                self.connections.add(stream)
            return stream, credentials
        except BaseException:
            stream.close()
            raise

    def start(self):
        private_dir(self.public.parent)
        private_dir(self.eva_backend.parent)
        original = socket_identity(self.public)
        require(not os.path.lexists(self.upstream) and not os.path.lexists(self.eva_public),
                "relay socket already exists")
        backend, credentials = self.connect(self.public)
        backend.close()
        self.connections.discard(backend)
        self.backend_identity = process_identity(credentials["pid"])
        self.public.rename(self.upstream)
        try:
            workspace = self.listener(self.public)
            self.receipt = {"public": str(self.public), "upstream": str(self.upstream),
                            "backend_inode": original, "proxy_inode": socket_identity(self.public)}
            eva = self.listener(self.eva_public)
            self.eva_inode = socket_identity(self.eva_public)
        except BaseException:
            if self.receipt is not None:
                restore_socket(self.receipt)
            elif not os.path.lexists(self.public):
                self.upstream.rename(self.public)
            raise
        self.events.emit("relay_started", relay=process_identity(os.getpid()),
                         backend=self.backend_identity, socket_restoration=self.receipt,
                         kernel_peer_identity="relay_process_not_gui")
        ready = {"relay_pid": os.getpid(), "eva_socket": str(self.eva_public),
                 "socket_restoration": self.receipt, "backend": self.backend_identity}
        (self.root / "ready.json").write_text(json.dumps(ready) + "\n")
        os.chmod(self.root / "ready.json", 0o600)
        for listener, kind in ((workspace, "workspace"), (eva, "eva")):
            self.spawn(self.accept, listener, kind)
        return ready

    def accept(self, listener, kind):
        while not self.stop.is_set():
            try:
                client, _ = listener.accept()
            except socket.timeout:
                continue
            except OSError:
                return
            try:
                credentials = peer(client)
                with self.lock:
                    if self.stop.is_set():
                        client.close()
                        return
                    require(len(self.connections) < 64, "too many relay connections")
                    self.next_connection += 1
                    number = self.next_connection
                    self.connections.add(client)
                client.settimeout(2)
                self.events.emit("connected", protocol=kind, connection=number, gui_peer=credentials,
                                 backend_peer_pid=os.getpid())
                target = self.workspace if kind == "workspace" else self.eva
                if not self.spawn(self.connection, target, client, credentials, number):
                    with self.lock:
                        self.connections.discard(client)
                    client.close()
            except Exception as error:
                client.close()
                if not self.stop.is_set():
                    self.fatal(error)

    def connection(self, target, client, credentials, number):
        try:
            target(client, credentials, number)
        except (EOFError, BrokenPipeError, ConnectionResetError, ConnectionAbortedError, socket.timeout) as error:
            self.events.emit("connection_closed", connection=number, reason=type(error).__name__)
        except OSError as error:
            if not self.stop.is_set():
                self.events.emit("transport_unavailable", connection=number, error=str(error))
        except Exception as error:
            if not self.stop.is_set():
                self.fatal(error)
        finally:
            with self.lock:
                self.eva_connections.pop(number, None)
                self.connections.discard(client)
            client.close()
            self.events.emit("disconnected", connection=number)

    def close_upstream(self, stream):
        with self.lock:
            self.connections.discard(stream)
        stream.close()

    def is_gui(self, credentials):
        return self.gui is not None and credentials["pid"] == self.gui["pid"]

    def hold(self, phase, identity, connection, **extra):
        with self.lock:
            if self.gate is None or self.gate["mode"] != phase:
                return
            operation = (identity.get("binding") or {}).get("operation_id")
            require(self.gate["operation_id"] in {None, operation}, "Save operation differs from armed operation")
            require(not self.gate_seen, "a second Save reached an armed gate")
            self.gate_seen = True
        deadline = time.monotonic() + self.config["hold_seconds"]
        self.events.emit("workspace_gate_held", phase=phase, connection=connection,
                         hold_deadline_monotonic_ns=int(deadline * 1e9), **identity, **extra)
        while not self.stop.is_set():
            if self.gate_release.wait(.02):
                self.events.emit("workspace_gate_released", phase=phase, connection=connection)
                return
            if time.monotonic() >= deadline:
                raise RuntimeError("fault gate exceeded its bounded hold; nothing was automatically released")
        raise EOFError("GUI/relay ended while the original frame was held")

    def workspace(self, client, credentials, number):
        frame, tail = read_line(client)
        identity = save_identity(packet(frame, "newline"))
        server, backend_peer = self.connect(self.upstream)
        try:
            require(backend_peer["pid"] == self.backend_identity["pid"], "Workspace backend process changed")
            if identity is None:
                server.sendall(frame + tail)
                self.copy_bytes(client, server)
                return
            require(self.is_gui(credentials), "Save came from an unbound or foreign GUI PID")
            require(not tail, "unexpected data following a Save command")
            self.events.emit("workspace_save_received", frame=frame, connection=number,
                             gui_peer=credentials, **identity)
            self.hold("before_forward", identity, number)
            require(not self.stop.is_set(), "relay stopped before forwarding Save")
            server.sendall(frame)
            self.events.emit("workspace_save_forwarded", connection=number, frame_sha256=sha(frame), **identity)
            reply, extra = read_line(server)
            require(not extra, "unexpected data following a Save reply")
            native = successful_draft(packet(reply, "newline"), identity)
            result = self.events.emit("workspace_save_reply", frame=reply, connection=number,
                                     success=native is not None, **identity)
            if native is not None:
                snapshot = native["snapshot"]
                self.hold("after_success_reply", identity, number, workspace_id=snapshot["id"],
                          incarnation=snapshot["incarnation"], sequence=snapshot["sequence"],
                          reply_event_id=result["event_id"])
            client.sendall(reply)
            self.events.emit("workspace_reply_forwarded", connection=number, frame_sha256=sha(reply), success=native is not None)
        finally:
            self.close_upstream(server)

    def copy_bytes(self, client, server):
        # Attach streams can switch from JSON to terminal bytes. Non-Save
        # connections remain opaque after their first command.
        while not self.stop.is_set():
            readable, _, _ = select.select([client, server], [], [], .1)
            for stream in readable:
                data = stream.recv(65536)
                if not data:
                    return
                (server if stream is client else client).sendall(data)

    def eva(self, client, credentials, number):
        server, backend_peer = self.connect(self.eva_backend)
        self.events.emit("eva_backend_connected", connection=number, backend_peer=backend_peer,
                         gui_peer=credentials)
        send_lock = threading.Lock()
        with self.lock:
            self.eva_connections[number] = (client, send_lock, credentials)
        parsers = {client: Frames("length"), server: Frames("length")}
        try:
            while not self.stop.is_set():
                readable, _, _ = select.select([client, server], [], [], .1)
                for stream in readable:
                    data = stream.recv(65536)
                    if not data:
                        parsers[stream].finish()
                        return
                    for frame in parsers[stream].feed(data):
                        direction = "client" if stream is client else "server"
                        value = packet(frame, "length")
                        body = value.get("body", {}) if direction == "client" else value
                        kind = body.get("type")
                        interesting = kind in {"agent_handoff", "agent_handoff_receipt", "agent_task_status"}
                        if interesting:
                            require(self.is_gui(credentials), "Eva handoff traffic came from an unbound GUI PID")
                        if direction == "server":
                            with send_lock:
                                client.sendall(frame)
                        else:
                            server.sendall(frame)
                        if interesting:
                            self.events.emit("eva_frame", frame=frame, connection=number, direction=direction,
                                             kind=kind, action="forward", gui_peer=credentials,
                                             operation_id=body.get("operation_id") or body.get("handoff", {}).get("operation_id"),
                                             outcome=body.get("outcome"), source_seq=value.get("source_seq"))
        finally:
            self.close_upstream(server)

    def inspect(self, command):
        require(isinstance(command, dict) and len(command) == 1
                and next(iter(command)) in READ_ONLY, "only independent read-only inspection is permitted")
        request = json.dumps({"Command": {"version": 2, "command": command}}, separators=(",", ":")).encode() + b"\n"
        stream, credentials = self.connect(self.upstream)
        try:
            require(credentials["pid"] == self.backend_identity["pid"], "inspection reached a different backend")
            stream.sendall(request)
            response, tail = read_line(stream)
            require(not tail, "unexpected inspection reply tail")
            value = packet(response, "newline")
            receipt = self.events.emit("backend_inspected", frame=response, command=next(iter(command)),
                                       request_sha256=sha(request), backend_peer=credentials,
                                       connection_is_independent=True)
            return {"response": value, "event": receipt}
        finally:
            self.close_upstream(stream)

    def commits(self, task_id):
        name = self.config.get("commit_log")
        require(name is not None, "no backend commit trace was configured")
        matches = []
        with Path(name).open("r") as stream:
            for line in stream:
                marker = "JTERM_WORKSPACE_NATIVE_COMMIT "
                if marker in line:
                    row = decode(line.split(marker, 1)[1])
                    if row.get("task_id") == task_id:
                        matches.append(row)
        require(len(matches) == 1, "expected one real backend COMMIT trace for this task")
        row = matches[0]
        require(row.get("clock") == "CLOCK_MONOTONIC" and type(row.get("before_ns")) is int
                and type(row.get("after_ns")) is int and 0 <= row["before_ns"] <= row["after_ns"],
                "malformed backend COMMIT timing")
        self.events.emit("backend_commit_observed", trace_path=name, trace=row)
        return row

    def control(self, command):
        action = command["action"]
        if action == "set_gui":
            require(self.gui is None, "one GUI identity per relay process")
            require(command["pid"] not in {os.getpid(), self.config["driver_pid"]},
                    "GUI identity must be separate from relay and driver")
            identity = process_identity(command["pid"])
            require(identity["start_ticks"] == command["start_ticks"], "GUI PID was reused")
            self.gui_fd = os.pidfd_open(identity["pid"])
            require(process_identity(identity["pid"]) == identity, "GUI changed while binding pidfd")
            self.gui = identity
            self.events.emit("gui_bound", gui=identity, backend_peer_pid=os.getpid(),
                             kernel_peer_identity_preserved=False)
            return identity
        if action == "arm":
            require(self.gui is not None and self.gate is None, "bind one GUI and arm once")
            require(command["mode"] in MODES, "unknown fault cut")
            self.gate = {"mode": command["mode"], "operation_id": command.get("operation_id")}
            return self.events.emit("gate_armed", **self.gate)
        if action == "release":
            require(self.gate_seen, "no original frame is held")
            self.gate_release.set()
            return {"released": True}
        if action == "inspect":
            return self.inspect(command["command"])
        if action == "commit":
            return self.commits(command["task_id"])
        if action == "replay":
            frame = base64.b64decode(command["frame_base64"], validate=True)
            value = exact_handoff(frame)
            require(sha(frame) == command["source"]["frame_sha256"], "replay digest differs from original")
            with self.lock:
                candidates = [(number, row) for number, row in self.eva_connections.items()
                              if self.is_gui(row[2])]
            require(len(candidates) == 1, "replay requires one active connection from the bound GUI")
            number, (client, send_lock, credentials) = candidates[0]
            with send_lock:
                client.sendall(frame)
            return self.events.emit("eva_exact_replay", frame=frame, connection=number, gui_peer=credentials,
                                    source=command["source"], operation_id=value["handoff"].get("operation_id"),
                                    injected=True, bytes_changed=False)
        if action == "close":
            self.stop.set()
            return {"closing": True}
        raise ValueError("unsupported relay control action")

    def run(self):
        ready = self.start()
        print(json.dumps({"ready": ready}), flush=True)
        pending = bytearray()
        while not self.stop.is_set():
            watched = [self.driver_fd] + ([self.gui_fd] if self.gui_fd is not None else [])
            dead, _, _ = select.select(watched, [], [], 0)
            if dead:
                self.events.emit("gui_exited" if self.gui_fd in dead else "driver_exited",
                                 gui=self.gui, pidfd_exit_observed=True)
                break
            if time.monotonic() - self.started > self.config["lifetime_seconds"]:
                self.fatal("relay lifetime exceeded")
                break
            readable, _, _ = select.select([sys.stdin], [], [], .05)
            if not readable:
                continue
            data = os.read(sys.stdin.fileno(), 65536)
            if not data:
                self.events.emit("driver_control_closed")
                break
            pending.extend(data)
            require(len(pending) <= CONTROL_LIMIT, "oversized control request")
            while b"\n" in pending:
                index = pending.index(10)
                line = bytes(pending[:index])
                del pending[:index + 1]
                command = decode(line)
                try:
                    result = self.control(command)
                    response = {"id": command["id"], "result": result}
                except Exception as error:
                    self.fatal(error)
                    response = {"id": command.get("id"), "error": str(error)}
                print(json.dumps(response), flush=True)
        return int(self.failed)

    def close(self):
        self.stop.set()
        with self.lock:
            active = list(self.connections)
        for stream in active + self.listeners:
            try:
                stream.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            stream.close()
        deadline = time.monotonic() + 2
        for thread in self.threads:
            thread.join(max(0, deadline - time.monotonic()))
        require(not any(thread.is_alive() for thread in self.threads), "relay worker failed to stop")
        restored = restore_socket(self.receipt) if self.receipt else False
        if self.eva_inode is not None and os.path.lexists(self.eva_public):
            require(socket_identity(self.eva_public) == self.eva_inode, "Eva relay socket identity changed")
            self.eva_public.unlink()
        for descriptor in (self.gui_fd, self.driver_fd):
            if descriptor is not None:
                os.close(descriptor)
        self.events.emit("relay_closed", workspace_socket_restored=restored,
                         sockets_closed=True, backend_peer_identity="relay_process_ends_here")


class CreationRelay:
    """Parent-side API. close() must finish before launching a replacement GUI."""

    def __init__(self, *, workspace_socket, eva_socket, output_dir, env, commit_log=None,
                 hold_seconds=8, lifetime_seconds=300):
        require(0 < hold_seconds <= 8 and 0 < lifetime_seconds <= 600, "invalid relay time bounds")
        self.root = Path(output_dir).absolute()
        self.root.mkdir(mode=0o700, parents=False, exist_ok=False)
        private_dir(self.root)
        self.env = dict(env)
        self.config = {"workspace_socket": str(Path(workspace_socket).absolute()),
                       "eva_socket": str(Path(eva_socket).absolute()), "output_dir": str(self.root),
                       "commit_log": str(Path(commit_log).absolute()) if commit_log else None,
                       "driver_pid": os.getpid(), "hold_seconds": hold_seconds,
                       "lifetime_seconds": lifetime_seconds}
        self.process = None
        self.ready = None
        self.sequence = 0
        self.pending = bytearray()
        self.log = None
        self.close_receipt = None

    @property
    def eva_socket(self):
        return self.root / "eva.sock"

    def _read(self, timeout=5):
        deadline = time.monotonic() + timeout
        while b"\n" not in self.pending:
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not select.select([self.process.stdout], [], [], max(0, remaining))[0]:
                raise TimeoutError("relay control reply deadline")
            data = os.read(self.process.stdout.fileno(), 65536)
            if not data:
                raise RuntimeError("relay exited; inspect events.jsonl and relay.log")
            self.pending.extend(data)
            require(len(self.pending) <= WORKSPACE_LIMIT * 2, "oversized control response")
        index = self.pending.index(10)
        result = decode(bytes(self.pending[:index]))
        del self.pending[:index + 1]
        return result

    def start(self):
        require(self.process is None, "relay already started")
        config = self.root / "config.json"
        config.write_text(json.dumps(self.config) + "\n")
        config.chmod(0o600)
        self.log = (self.root / "relay.log").open("wb")
        self.process = subprocess.Popen([sys.executable, str(Path(__file__).resolve()), "serve", str(config)],
                                        env=self.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=self.log, start_new_session=True)
        try:
            self.ready = self._read()["ready"]
            require(self.ready["relay_pid"] == self.process.pid, "unexpected relay identity")
            return self
        except BaseException:
            self.close()
            raise

    def _call(self, action, **fields):
        require(self.process is not None and self.process.poll() is None, "relay is not running")
        self.sequence += 1
        data = json.dumps({"id": self.sequence, "action": action, **fields}).encode() + b"\n"
        require(len(data) <= CONTROL_LIMIT, "oversized control call")
        self.process.stdin.write(data)
        self.process.stdin.flush()
        result = self._read()
        require(result.get("id") == self.sequence, "unexpected control response order")
        if "error" in result:
            raise RuntimeError(result["error"])
        return result["result"]

    def set_gui(self, pid):
        identity = process_identity(pid)
        return self._call("set_gui", pid=pid, start_ticks=identity["start_ticks"])

    def arm(self, mode, operation_id=None):
        return self._call("arm", mode=mode, operation_id=operation_id)

    def release(self):
        return self._call("release")

    def read(self):
        path = self.root / "events.jsonl"
        if not path.exists():
            return []
        data = path.read_bytes()
        return [decode(line) for line in data.split(b"\n")[:-1] if line]

    def wait_event(self, event, *, after=0, timeout=5, predicate=None):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            rows = self.read()
            failures = [row for row in rows if row["event"] == "relay_error"]
            if failures:
                raise RuntimeError(failures[-1]["error"])
            matches = [row for row in rows if row["event_id"] > after and row["event"] == event
                       and (predicate is None or predicate(row))]
            if matches:
                return matches[0]
            if self.process is not None and self.process.poll() is not None:
                raise RuntimeError(f"relay exited without {event}")
            time.sleep(.02)
        raise TimeoutError(f"missing relay event: {event}")

    def inspect(self, command):
        return self._call("inspect", command=command)

    def inspect_native(self, workspace_id):
        result = self.inspect({"InspectNative": {"id": workspace_id}})
        return result["response"]["Reply"]["Ok"]["Native"]

    def inspect_handoff(self, binding, task_id=None):
        command = ({"InspectEvaHandoff": {"id": None, "task_id": task_id, "binding": binding}}
                   if task_id is not None else {"InspectEvaHandoffByOperation": {"binding": binding}})
        return self.inspect(command)

    def commit_trace(self, task_id):
        return self._call("commit", task_id=task_id)

    def replay_handoff(self, original_event, *, source_dir=None):
        root = Path(source_dir or self.root).resolve(strict=True)
        require(original_event.get("event") == "eva_frame" and original_event.get("direction") == "server"
                and original_event.get("kind") == "agent_handoff" and original_event.get("action") == "forward",
                "replay needs an observed original server AgentHandoff")
        events = [decode(line) for line in (root / "events.jsonl").read_bytes().split(b"\n")[:-1] if line]
        require(sum(row == original_event for row in events) == 1, "original event is absent or duplicated")
        relative = Path(original_event["frame_file"])
        require(not relative.is_absolute() and ".." not in relative.parts, "invalid replay artifact path")
        path = (root / relative).resolve(strict=True)
        require(path.is_relative_to(root), "replay artifact escapes its evidence directory")
        frame = path.read_bytes()
        require(len(frame) == original_event["frame_bytes"] and sha(frame) == original_event["frame_sha256"],
                "original replay artifact changed")
        exact_handoff(frame)
        return self._call("replay", frame_base64=base64.b64encode(frame).decode(),
                          source={"event_id": original_event["event_id"], "source_dir": str(root),
                                  "frame_sha256": sha(frame)})

    def close(self):
        if self.close_receipt is not None:
            return self.close_receipt
        if self.process is None:
            return {"started": False}
        if self.process.poll() is None:
            try:
                self._call("close")
            except (OSError, ValueError, RuntimeError, TimeoutError):
                pass
            try:
                self.process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait(timeout=3)
        receipt_path = self.root / "ready.json"
        ready = self.ready or (decode(receipt_path.read_bytes()) if receipt_path.exists() else None)
        restored = restore_socket(ready["socket_restoration"]) if ready else None
        if self.log is not None:
            self.log.close()
        for stream in (self.process.stdin, self.process.stdout):
            stream.close()
        self.close_receipt = {"relay_pid": self.process.pid, "relay_exit_code": self.process.returncode,
                              "relay_exit_observed": True, "workspace_socket_restored": restored,
                              "kernel_peer_identity_preserved": False,
                              "must_inspect_view_leases_after_exit": True}
        (self.root / "closed.json").write_text(json.dumps(self.close_receipt) + "\n")
        return self.close_receipt

    def __enter__(self):
        return self.start()

    def __exit__(self, *_):
        self.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("serve",))
    parser.add_argument("config", type=Path)
    args = parser.parse_args()
    server = Server(decode(args.config.read_bytes()))
    for number in (signal.SIGTERM, signal.SIGINT):
        signal.signal(number, lambda *_: server.stop.set())
    try:
        return server.run()
    except Exception as error:
        server.fatal(error)
        return 1
    finally:
        server.close()


if __name__ == "__main__":
    raise SystemExit(main())
