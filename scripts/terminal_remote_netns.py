"""Optional Linux-only network fixture for native-terminal-remote-smoke.py.

Like JWM's private phone-relay test, all network configuration takes place
inside disposable user and network namespaces. No default routes exist.
Each terminal machine has a route to the relay registration IP only.
Only the browser is on the relay's HTTPS network.
"""
import os
from pathlib import Path
import subprocess


REGISTRATION = "192.0.2.1"
PUBLIC = "203.0.113.1"


def isolate(cleanup, stop, machines):
    if not hasattr(os, "unshare"):
        raise RuntimeError("--netns needs Linux, Python 3.12+, iproute2 and util-linux")
    uid, gid = os.getuid(), os.getgid()
    initial = os.readlink("/proc/self/ns/net")
    os.unshare(os.CLONE_NEWUSER | os.CLONE_NEWNET)
    if os.readlink("/proc/self/ns/net") == initial:
        raise RuntimeError("network namespace creation failed")
    Path("/proc/self/uid_map").write_text(f"0 {uid} 1\n")
    Path("/proc/self/setgroups").write_text("deny\n")
    Path("/proc/self/gid_map").write_text(f"0 {gid} 1\n")
    # The test runner and its optional browser are the phone. Start an
    # empty network for each other fixture, including the relay itself.
    prefix = {"phone": []}

    def ip(space, *args):
        return subprocess.check_output([*prefix[space], "ip", *args], text=True, timeout=5)

    ip("phone", "link", "set", "lo", "up")
    for name in machines:
        child = subprocess.Popen(["unshare", "--net", "sh", "-ec", "echo ready; exec cat"],
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                 start_new_session=True)
        cleanup.callback(stop, child)
        if child.stdout.readline() != b"ready\n":
            raise RuntimeError(f"unable to create test network for {name}")
        prefix[name] = ["nsenter", "-t", str(child.pid), "-n", "--"]
        ip(name, "link", "set", "lo", "up")

    ip("relay", "addr", "add", REGISTRATION + "/32", "dev", "lo")
    clients = {}
    for n, name in enumerate((k for k in prefix if k != "relay"), 1):
        subnet = "203.0.113" if name == "phone" else f"10.76.{n}"
        edge = f"peer{n}"
        ip("phone", "link", "add", name, "type", "veth", "peer", "name", edge)
        for space, device, suffix in [(name, name, 2), ("relay", edge, 1)]:
            if space != "phone":
                ip("phone", "link", "set", device, "netns", prefix[space][2])
            ip(space, "addr", "add", f"{subnet}.{suffix}/30", "dev", device)
            ip(space, "link", "set", device, "up")
        if name != "phone":
            ip(name, "route", "add", REGISTRATION + "/32", "via", f"{subnet}.1")
        clients[name] = f"{subnet}.2"

    for name in prefix:
        assert not ip(name, "-4", "route", "show", "default")
    for name in clients:
        for peer, addr in clients.items():
            if name != peer:
                route = subprocess.run([*prefix[name], "ip", "-4", "route", "get", addr],
                                       capture_output=True, timeout=5)
                assert route.returncode != 0, f"unexpected direct route from {name} to {peer}"
    print(f"ok  {len(prefix)} private networks / no default or direct client routes", flush=True)
    return {env["XDG_RUNTIME_DIR"]: prefix[name] for name, env in machines.items()}
