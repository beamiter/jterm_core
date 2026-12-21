#!/usr/bin/env python3
"""Check cell-addressed colored dividers on a private Xvfb desktop.

The synthetic executable is named codex to exercise the local foreground
path. No provider request or real user profile is used.
"""

import argparse
import ctypes
import hashlib
import importlib.util
import json
import os
import shlex
import shutil
import subprocess
import sys
import time
from pathlib import Path

import numpy as np
from PIL import Image

HERE = Path(__file__).resolve().parent
FIXTURE = r"""
import os
import sys
import time
from pathlib import Path

out = Path(sys.argv[1])
os.environ["SHELL"] = "/bin/sh"


def draw(shift=0):
    rows, cols = os.get_terminal_size().lines, os.get_terminal_size().columns
    split = max(25, min(cols - 25, cols // 2))
    second = max(12, split // 2)
    file_only = len(sys.argv) > 2 and sys.argv[2] == "file"
    labels = [
        "Command Center",
        "Cloud ☁️ 2026",
        "中文命令中心",
        "文件.rs ×",
        "☁️ x 中文",
        "1234 source",
        "bold ASCII",
        "嵌入式 👩‍💻",
    ]
    text = "\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b[?25l\x1b[2J"
    for row in range(1, min(rows - 3, 21)):
        label = labels[(row - 1 + shift) % len(labels)]
        text += f"\x1b[{row};1H\x1b[0m"
        if row % 3 == 0:
            text += "\x1b[1m"
        text += label
        if not file_only:
            text += f"\x1b[{row};{second}H\x1b[0;38;2;241;37;173m│"
            text += (
                f"\x1b[{row};{second + 2}H\x1b[0m" + labels[(row + shift) % len(labels)]
            )
        text += f"\x1b[{row};{split}H\x1b[0;38;2;241;37;173m│"
        text += f"\x1b[{row};{split + 2}H\x1b[0m文件.rs ×"
    # The prompt must stay visible even when the lines above use fallback fonts.
    text += f"\x1b[{rows - 1};1H\x1b[0;38;2;42;246;73m█\x1b[0m>"
    sys.stdout.write(text)
    sys.stdout.flush()
    (out / "ready").write_text(str(rows))


for _ in range(5):
    draw()
    time.sleep(0.4)
while not (out / "resume").exists():
    time.sleep(0.05)
sys.stdout.write("\x1b[?1000l\x1b[?1006l\x1b[?1049l")
sys.stdout.flush()
time.sleep(0.3)
draw(3)
(out / "restored").touch()
while True:
    time.sleep(1)
"""


def helpers():
    spec = importlib.util.spec_from_file_location(
        "sidebar", HERE / "native-codex-sidebar-smoke.py"
    )
    m = importlib.util.module_from_spec(spec)
    sys.dont_write_bytecode = True
    spec.loader.exec_module(m)
    return m


def measure(path, rails=2):
    image = np.asarray(Image.open(path).convert("RGB"))
    r, g, b = (
        image[:, :, 0].astype(int),
        image[:, :, 1].astype(int),
        image[:, :, 2].astype(int),
    )
    mask = (r > 150) & (b > 100) & (g < 105) & (r - g > 65) & (b - g > 45)
    # Find scan lines with enough pixels for the requested divider count.
    ys = np.where(mask.sum(axis=1) >= rails)[0]
    if not len(ys):
        raise RuntimeError("No marked divider pixels")
    # Twenty rows were addressed explicitly. The colored rails can connect
    # vertically, so sample each known row at its middle rather than assuming
    # gaps between glyphs.
    stride = (int(ys[-1]) - int(ys[0]) + 1) / 20
    positions = []
    for row in range(20):
        center = round(ys[0] + (row + 0.5) * stride)
        xs = np.where(mask[max(0, center - 1) : center + 2].any(axis=0))[0]
        clusters = np.split(xs, np.where(np.diff(xs) > 8)[0] + 1)
        centers = [float(np.median(part)) for part in clusters if len(part)]
        if len(centers) == rails:
            positions.append(centers)
    if len(positions) != 20:
        raise RuntimeError(f"Only {len(positions)} complete divider rows")
    arr = np.asarray(positions)
    spread = np.ptp(arr, axis=0).tolist()
    # A change to blank padding must never raise the paragraph height
    # enough to push the input row off screen. Only the prompt is green.
    prompt = (r < 95) & (g > 190) & (b < 125)
    prompt_visible = np.count_nonzero(prompt[ys[-1] + 1 :]) >= 12
    result = {
        "prompt_visible": prompt_visible,
        "rows": len(positions),
        "positions": positions,
        "horizontal_spread": spread,
        "pass": prompt_visible and all(v <= 1 for v in spread),
    }
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--allow-drift", action="store_true")
    parser.add_argument(
        "--file-only",
        action="store_true",
        help="one file sidebar divider without Command Center",
    )
    parser.add_argument("frontends", nargs="+")
    args = parser.parse_args()
    if not os.environ.get("JTERM_PRIVATE_DIVIDER"):
        env = os.environ.copy()
        for key in ["WAYLAND_DISPLAY", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS"]:
            env.pop(key, None)
        env["JTERM_PRIVATE_DIVIDER"] = "1"
        return subprocess.call(
            [
                "xvfb-run",
                "-a",
                "-s",
                "-screen 0 1800x1150x24",
                "dbus-run-session",
                "--",
                sys.executable,
                __file__,
                *sys.argv[1:],
            ],
            env=env,
        )
    if os.environ.get("DISPLAY", "").split(":")[-1].split(".")[0] in ("", "0"):
        parser.error("private Xvfb required")
    if ctypes.CDLL(None, use_errno=True).prctl(36, 1, 0, 0, 0):
        raise OSError("subreaper")
    os.umask(0o077)
    args.output = args.output.resolve()
    args.output.mkdir(parents=True, exist_ok=False)
    m = helpers()
    base = m.load_fixture(
        HERE.parents[1] / "frost/scripts/native_codex_responses_fixture.py"
    )
    results = {}
    for entry in args.frontends:
        name, _, binary = entry.partition("=")
        if name in results or name not in m.APPS or not os.access(binary, os.X_OK):
            parser.error(entry)
        out = args.output / name
        with base.LoopbackResponses() as server:
            env, work = server.write_profile(out, mode="fullscreen")
            runtime = out / "runtime/codex"
            shutil.copyfile(Path(sys.executable).resolve(), runtime)
            runtime.chmod(0o700)
            source = out / "fixture.py"
            source.write_text(FIXTURE)
            launcher = out / "fixture-shell"
            launcher.write_text(
                "#!/bin/sh\nexport SHELL=/bin/sh\nexec "
                + shlex.join(
                    [
                        str(runtime),
                        str(source),
                        str(out),
                        "file" if args.file_only else "command",
                    ]
                )
                + "\n"
            )
            launcher.chmod(0o700)
            env["SHELL"] = str(launcher)
            with m.native_app(
                name,
                Path(binary).resolve(),
                out,
                env,
                work,
                "block",
                "wgpu",
                initial_size=(1592, 900),
                font="JetBrainsMono Nerd Font Mono 12px",
                font_scale=1.425,
            ) as (app, env):
                desktop = m.NativeWindow(app, env, out, (1592, 900))
                if name == "aether":
                    desktop.key("ctrl+shift+t")
                    time.sleep(1)
                    desktop.type(shlex.join(["env", "SHELL=/bin/sh", str(launcher)]))
                    desktop.key("Return")
                m.wait_for((out / "ready").exists, "fixture screen", app)
                time.sleep(2.2)
                results[name] = measure(
                    desktop.screenshot("dividers"), 1 if args.file_only else 2
                )
                (out / "resume").touch()
                m.wait_for((out / "restored").exists, "return to alternate screen", app)
                time.sleep(0.5)
                restored = measure(
                    desktop.screenshot("restored"), 1 if args.file_only else 2
                )
                results[name]["restored"] = restored
                results[name]["pass"] &= restored["pass"]
                results[name]["sha256"] = hashlib.sha256(
                    Path(binary).read_bytes()
                ).hexdigest()
                print(
                    name,
                    results[name]["horizontal_spread"],
                    restored["horizontal_spread"],
                    flush=True,
                )
    (args.output / "results.json").write_text(json.dumps(results, indent=2))
    return int(not args.allow_drift and any(not r["pass"] for r in results.values()))


if __name__ == "__main__":
    raise SystemExit(main())
