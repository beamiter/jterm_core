import hashlib
import json
import os
from pathlib import Path
import subprocess
import time

from PIL import Image

p = Path(__file__).resolve().parent
auth = p / "display-auth"
auth.touch(mode=0o600)
records = subprocess.check_output(["xauth", "nlist", os.environ["DISPLAY"]], text=True)
subprocess.run(["xauth", "-f", str(auth), "nmerge", "-"],
               input="".join("ffff" + line[4:] + "\n" for line in records.splitlines()),
               text=True, check=True)
results, crops = {}, {}
markers = {(11, 22, 33), (26, 45, 65)}
for label in ("before", "after"):
    binary = p / ("pixel-" + label)
    ready = p / (label + ".ready")
    name = f"jterm-han-pixel-{os.getpid()}-{label}"
    command = [
        "docker", "run", "--rm", "--name", name, "--network", "none",
        "--cpuset-cpus", "16-23", "--user", f"{os.getuid()}:{os.getgid()}",
        "--entrypoint", "dbus-run-session", "-e", "DISPLAY", "-e", "XAUTHORITY=/display-auth",
        "-e", "GDK_BACKEND=x11", "-e", "GTK_A11Y=none", "-e", "GSK_RENDERER=cairo",
        "-v", f"{auth}:/display-auth:ro", "-v", "/tmp/.X11-unix:/tmp/.X11-unix:ro",
        "-v", f"{p}:{p}", "five-gtk-sdk:ubuntu24-2ccc048",
        str(binary), str(p), "/usr/bin/python3", str(p / "paint.py"), str(ready),
    ]
    with (p / (label + ".log")).open("w") as log:
        proc = subprocess.Popen(command, stdout=log, stderr=log)
        try:
            deadline = time.monotonic() + 10
            while not ready.exists() and time.monotonic() < deadline and proc.poll() is None:
                time.sleep(.04)
            assert ready.read_bytes() == bytes.fromhex("1b5b343b3152")
            window = subprocess.check_output(
                ["xdotool", "search", "--onlyvisible", "--name", "^Hosted pixel probe$"], text=True
            ).splitlines()
            assert len(window) == 1, window
            path = p / (label + ".png")
            for _ in range(20):
                subprocess.run(["import", "-window", window[0], str(path)], check=True)
                image = Image.open(path).convert("RGB")
                counts = {k: sum(pixel == k for pixel in image.getdata()) for k in markers}
                if min(counts.values()) > 1000:
                    break
                time.sleep(.1)
            assert min(counts.values()) > 1000, counts
            coords = [(i % image.width, i // image.width) for i, c in enumerate(image.getdata()) if c in markers]
            xs, ys = zip(*coords)
            bounds = min(xs), min(ys), max(xs) + 1, max(ys) + 1
            crop = image.crop(bounds)
            crop.save(p / (label + "-crop.png"))
            crops[label] = crop.tobytes()
            results[label] = dict(
                binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                size=image.size, crop=bounds, geometry_reply=ready.read_bytes().hex(),
                masked_background_counts={str(k): v for k, v in counts.items()},
                crop_sha256=hashlib.sha256(crops[label]).hexdigest(),
            )
        finally:
            subprocess.run(["docker", "stop", "--timeout", "2", name], stdout=log, stderr=log)
            proc.wait(timeout=6)
    time.sleep(.1)
assert results["before"]["crop"] == results["after"]["crop"]
assert crops["before"] == crops["after"]
(p / "pixel-parity.json").write_text(json.dumps({
    "status": "passed",
    "scope": "Actual Hosted GTK/X11 PTY rendered text, crop located by two RGB background colors",
    "paint_sha256": hashlib.sha256((p / "paint.py").read_bytes()).hexdigest(),
    "results": results,
}, indent=2) + "\n")
