#!/usr/bin/env python3
"""Exercise isolation, startup and teardown without connecting to a desktop."""
from contextlib import contextmanager, ExitStack
import json
import os
from pathlib import Path
import socket
import sys
import tempfile
import unittest
from unittest import mock

import native_wayland_desktop as wayland


OUTPUT = {"active": True, "name": "HEADLESS-1", "scale": 1,
          "rect": {"x": 0, "y": 0, "width": 1700, "height": 1100}}


class WaylandSessionTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.out = Path(directory.name) / ("deep-" * 25)
        self.out.mkdir()

    def test_rejects_inactive_physical_scaled_or_multiple_displays(self):
        for outputs in [[], [OUTPUT, OUTPUT], [dict(OUTPUT, active=False)],
                        [dict(OUTPUT, name="HDMI-1")], [dict(OUTPUT, scale=2)],
                        [dict(OUTPUT, rect=dict(OUTPUT["rect"], width=800))]]:
            with self.subTest(outputs=outputs), self.assertRaises(RuntimeError):
                wayland._check_display(outputs)

    def test_session_owns_short_sockets_and_restores_environment_after_exception(self):
        events = []
        inherited = {key: "external" for key in ("DISPLAY", "XAUTHORITY", "WAYLAND_SOCKET",
                     "WAYLAND_DISPLAY", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS", "AT_SPI_BUS_ADDRESS",
                     "XDG_RUNTIME_DIR", "HOME", "WLR_RENDER_DRM_DEVICE")}

        @contextmanager
        def services(command, env, log):
            self.assertNotIn("external", env.values())
            events.append(command[0])
            with ExitStack() as stack:
                if command[0] == "sway":
                    self.assertEqual(env["WLR_BACKENDS"], "headless")
                    self.assertIn("xwayland disable", Path(command[-1]).read_text().splitlines())
                    self.assertNotIn("repeat_delay", Path(command[-1]).read_text())
                    names = ["wayland-0", "sway-ipc.123.sock"]
                else:
                    names = ["bus"]
                for name in names:
                    server = stack.enter_context(socket.socket(socket.AF_UNIX))
                    server.bind(str(Path(env["XDG_RUNTIME_DIR"]) / name))
                try:
                    yield mock.Mock(poll=lambda: None)
                finally:
                    events.append("exit " + command[0])

        with mock.patch.dict(os.environ, inherited), mock.patch.object(wayland, "_service", services), \
             mock.patch.object(wayland.subprocess, "check_output", return_value=json.dumps([OUTPUT])):
            before = os.environ.copy()
            with self.assertRaisesRegex(RuntimeError, "application failed"):
                with wayland.session(self.out, Path(sys.executable)):
                    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
                    self.assertTrue((runtime / "bus").is_socket())
                    self.assertEqual(os.environ["DBUS_SESSION_BUS_ADDRESS"], f"unix:path={runtime}/bus")
                    for key in ("WAYLAND_DISPLAY", "SWAYSOCK"):
                        self.assertTrue(Path(os.environ[key]).is_socket())
                    self.assertNotIn("external", os.environ.values())
                    self.assertNotIn("DISPLAY", os.environ)
                    self.assertNotIn("WAYLAND_SOCKET", os.environ)
                    self.assertEqual(os.environ["XDG_SESSION_TYPE"], "wayland")
                    raise RuntimeError("application failed")
            self.assertEqual(os.environ.copy(), before)
            self.assertFalse(runtime.exists())
        self.assertEqual(events, ["dbus-daemon", "sway", "exit sway", "exit dbus-daemon"])
        report = json.loads((self.out / "wayland-session.json").read_text())
        self.assertEqual(report["backend"], "wayland")
        self.assertIs(report["xwayland"], False)
        self.assertEqual(report["compositor"], "sway")

    def test_service_exited_before_socket_is_a_startup_failure(self):
        with wayland._service([sys.executable, "-c", "raise SystemExit(1)"], {}, self.out / "log") as proc:
            with self.assertRaisesRegex(RuntimeError, "exited before creating"):
                wayland._socket(self.out, "missing", proc)
        self.assertEqual(proc.returncode, 1)

    def test_service_reaped_on_error(self):
        with self.assertRaises(ValueError):
            with wayland._service([sys.executable, "-c", "import time; time.sleep(30)"],
                                  {}, self.out / "log") as proc:
                raise ValueError()
        self.assertIsNotNone(proc.returncode)
        with self.assertRaises(ChildProcessError):
            os.waitpid(proc.pid, os.WNOHANG)


if __name__ == "__main__":
    unittest.main()
