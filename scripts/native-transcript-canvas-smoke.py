#!/usr/bin/env python3
"""Isolated native X11 visual acceptance for the four transcript canvases.

Uses real shell/OSC integration and X11 wheel events. Captures actual displayed
pixels; it is functional software-rendering evidence, not a hardware benchmark.
This opt-in acceptance diagnostic is not installed with the applications.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import runpy
import select
import subprocess
import time

from PIL import ImageGrab
import numpy as np


def marker_pixels_rgb(frame, top=90, bottom=600, left=140, right=940):
    """Track opaque glyph pixels from the fixture's exact truecolor SGR."""
    # Antialiased edges can blend against a changing background even after
    # every glyph has stopped. Compare all solid pixels, including their x/y.
    rgb = np.asarray(frame)[top:bottom, left:right, :3]
    return (rgb[:, :, 0] == 241) & (rgb[:, :, 1] == 88) & (rgb[:, :, 2] == 200)


def marker_signature(frame):
    pink = marker_pixels_rgb(frame)
    rows = np.flatnonzero(pink.sum(axis=1) >= 12).tolist()
    return {"signature": hashlib.sha256(pink.tobytes()).hexdigest(),
            "marker_pixels": int(pink.sum()), "marker_rows": rows}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("app", choices=["anvil", "forge", "ember", "frost"])
    parser.add_argument("mode", choices=["block", "chat"])
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    # The native hosts reject group-writable profiles, even in private displays.
    os.umask(0o077)
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    task_home = out / "home"
    task_home.mkdir()
    runtime = out / "runtime"
    runtime.mkdir(mode=0o700)
    env = os.environ.copy()
    for key in ("DISPLAY", "WAYLAND_DISPLAY", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS"):
        env.pop(key, None)
    env.update(
        HOME=str(task_home),
        XDG_CONFIG_HOME=str(task_home / ".config"),
        XDG_DATA_HOME=str(task_home / ".local/share"),
        XDG_STATE_HOME=str(task_home / ".local/state"),
        XDG_CACHE_HOME=str(task_home / ".cache"),
        XDG_RUNTIME_DIR=str(runtime),
        LIBGL_ALWAYS_SOFTWARE="1",
        GDK_BACKEND="x11",
        GSK_RENDERER="cairo",
        ICED_BACKEND="tiny-skia",
        RUST_LOG="warn",
        SHELL="/bin/bash",
        LANG="C.UTF-8",
        CANVAS_PROBE_READY=str(out / "shell-ready"),
    )
    config_dir = Path(env["XDG_CONFIG_HOME"]) / args.app
    config_dir.mkdir(parents=True)
    config = (
        'shell = "/bin/bash"\n'
        f'terminal_mode = "{args.mode}"\n'
        'opacity = 1.0\nascii_organism_enabled = false\n'
    )
    argv = [str(args.binary.resolve())]
    if args.app in ("anvil", "forge"):
        config += 'font = "DejaVu Sans Mono 13"\n'
        argv.append("--no-restore")
    else:
        config += 'restore_session = false\ninitial_width = 1100\ninitial_height = 760\n'
    if args.app == "ember":
        config += 'app_renderer = "glow"\n'
    (config_dir / "config.toml").write_text(config)
    shell_profile = Path(__file__).with_name("native-command-markers.bash").read_text()
    for name in (".bashrc", ".bash_profile"):
        (task_home / name).write_text(shell_profile)

    processes = []
    logs = []
    result = {"app": args.app, "mode": args.mode, "renderer": "Xvfb/software",
              "binary_sha256": hashlib.sha256(args.binary.read_bytes()).hexdigest()}
    def run(*command, check=True):
        return subprocess.run(command, env=env, capture_output=True, text=True,
                              timeout=10, check=check)
    def capture(name=None):
        frame = ImageGrab.grab(xdisplay=env["DISPLAY"])
        if name:
            frame.save(out / (name + ".png"))
        return frame
    def wait_for_prompt(sequence):
        deadline = time.monotonic() + 10
        ready = out / "shell-ready"
        while time.monotonic() < deadline:
            if ready.exists() and ready.read_text().strip() == str(sequence):
                return
            time.sleep(0.02)
        raise AssertionError(f"shell did not finish command {sequence}; see app.log")
    def first_marker_y(frame):
        pink = marker_pixels_rgb(frame, 45, 680, 0, 1100)
        rows = np.flatnonzero(pink.sum(axis=1) >= 12)
        assert len(rows), "first short-history output is visibly rendered"
        return int(rows[0]) + 45
    probe = runpy.run_path(str(Path(__file__).with_name("native-cli-reading-smoke.py")))
    reap = None
    try:
        reap = probe["adopt_fixture_helpers"](result)
        log = (out / "xvfb.log").open("w")
        logs.append(log)
        server = subprocess.Popen(["Xvfb", "-displayfd", "1", "-screen", "0",
                                   "1280x900x24", "-nolisten", "tcp"],
                                  stdout=subprocess.PIPE, stderr=log, text=True)
        processes.append(server)
        assert select.select([server.stdout], [], [], 10)[0], "Xvfb readiness"
        number = server.stdout.readline().strip()
        assert number.isdigit(), "Xvfb display number"
        env["DISPLAY"] = ":" + number
        log = (out / "app.log").open("w")
        logs.append(log)
        app = subprocess.Popen(argv, env=env, cwd=out,
                               stdout=log, stderr=log)
        processes.append(app)
        deadline = time.monotonic() + 20
        window = None
        while time.monotonic() < deadline:
            assert app.poll() is None, "application exited; see app.log"
            reply = run("xdotool", "search", "--onlyvisible", "--pid", str(app.pid), check=False)
            if reply.returncode == 0 and reply.stdout.strip():
                window = reply.stdout.splitlines()[-1]
                break
            time.sleep(0.1)
        assert window, "mapped app window"
        run("xdotool", "windowmove", window, "0", "0")
        run("xdotool", "windowsize", window, "1100", "760")
        run("xdotool", "windowfocus", "--sync", window)
        run("xdotool", "mousemove", "20", "750")
        wait_for_prompt(0)
        time.sleep(0.7)
        capture("startup")
        short_positions = []
        for i in range(18):
            command = f"canvas_sample {i}"
            run("xdotool", "type", "--clearmodifiers", "--delay", "10", "--", command)
            run("xdotool", "key", "--clearmodifiers", "Return")
            wait_for_prompt(i + 1)
            time.sleep(0.09)
            if i < 2:
                time.sleep(0.35)
                frame = capture(f"short-{i + 1}-blocks")
                short_positions.append(first_marker_y(frame))
        result["short_history_first_output_y"] = short_positions
        assert short_positions[0] == short_positions[1], (
            "adding the second short block moved the first block's canvas origin: "
            f"{short_positions}"
        )
        time.sleep(0.8)
        before = capture("before-wheel")
        initial = marker_signature(before)
        assert initial["marker_pixels"] > 30, "synthetic history is visibly rendered"
        marker_y, marker_x = np.nonzero(marker_pixels_rgb(before))
        point = len(marker_y) // 2
        pointer_x, pointer_y = int(marker_x[point]) + 140, int(marker_y[point]) + 90
        result["wheel_pointer"] = [pointer_x, pointer_y]
        run("xdotool", "mousemove", str(pointer_x), str(pointer_y))
        frames = []
        samples = []
        start = time.monotonic()
        # xdotool click sleeps 100 ms after dispatch, hiding the first frames.
        run("xdotool", "mousedown", "4", "mouseup", "4")
        for i in range(35):
            frame = capture()
            frames.append(frame)
            samples.append({"seconds": time.monotonic() - start, **marker_signature(frame)})
            time.sleep(1 / 90)
        frames[0].save(out / "wheel-first.png")
        frames[-1].save(out / "wheel-settled.png")
        frames[0].save(out / "wheel.gif", save_all=True, append_images=frames[1:],
                       duration=18, loop=0)
        # A hover decoration hiding part of a line changes the mask hash.
        # Require vertical motion, including both vacated and newly occupied rows.
        unique = len({tuple(sample["marker_rows"]) for sample in samples})
        old, new = set(initial["marker_rows"]), set(samples[-1]["marker_rows"])
        result.update(marker_pixels=initial["marker_pixels"],
                      initial_marker_rows=initial["marker_rows"],
                      distinct_wheel_positions=unique,
                      wheel_changed=bool(old - new and new - old),
                      samples=samples)
        assert result["wheel_changed"], "real wheel moved visible history"
        assert unique >= 4, f"wheel needs intermediate painted positions, observed {unique}"
        assert all(s["marker_pixels"] > 30 and s["marker_rows"] for s in samples), "blank wheel frame"
        time.sleep(0.2)
        settled = marker_signature(capture("rest"))["signature"]
        result["stable_after_settle"] = settled == samples[-1]["signature"]
        assert result["stable_after_settle"], "canvas must keep its settled position"
        result["status"] = "pass"
    except Exception as error:
        result.update(status="fail", error=str(error))
        try:
            capture("failure")
        except Exception:
            pass
        raise
    finally:
        probe["finish_fixture"](out, result, processes, logs, reap)
        print(json.dumps({k: v for k, v in result.items() if k != "samples"}, indent=2))


if __name__ == "__main__":
    main()
