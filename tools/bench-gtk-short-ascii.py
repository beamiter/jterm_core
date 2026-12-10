"""Visually verify styled and Unicode scrollback updates on an owned GTK/PTY."""
import argparse
import fcntl
import hashlib
import io
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import termios
import sys
import tempfile
import time

COLORS = ((227, 45, 151), (36, 207, 121))
ROUNDS = 9
ROWS = 2048
LINES = (
    b"\x1b[1mA \x1b[0mabc scroll fixture 0123456789 abcdefghijklmnopqrstuvwxyz\r\n",
    "\x1b[1mA \x1b[0m界e\u0301 scroll fixture 0123456789 abcdefghijklmnopqrstuvwxyz\r\n".encode(),
)


def payload(seq):
    r, g, b = COLORS[seq % 2]
    label = "ascii" if seq == 0 else "界e\u0301"
    trail = (
        f"\x1b[?25l\x1b[1mA \x1b[0m{label} visible sample {seq:02}\r\n"
        f"\x1b[48;2;{r};{g};{b}m"
    ).encode()
    return LINES[seq % len(LINES)] * ROWS + trail + b" " * 36 + b"\x1b[0m\r\n"


def atomic(path, data):
    staging = path.with_suffix(".tmp")
    staging.write_text(data, encoding="ascii")
    staging.replace(path)


def tty_geometry():
    payload = fcntl.ioctl(sys.stdout.fileno(), termios.TIOCGWINSZ, bytes(8))
    rows, columns, width_px, height_px = struct.unpack("=HHHH", payload)
    assert rows > 0 and columns > 0
    return dict(rows=rows, columns=columns, width_px=width_px, height_px=height_px)


def producer(root):
    assert os.isatty(sys.stdout.fileno())
    for seq in range(ROUNDS):
        signal = root / "advance"
        deadline = time.monotonic() + 45
        while not signal.exists() or signal.read_text() != str(seq):
            assert time.monotonic() < deadline, f"no request for round {seq}"
            time.sleep(.002)
        data = payload(seq)
        with open(sys.stdout.fileno(), "wb", closefd=False) as out:
            out.write(data)
        atomic(root / f"tty-{seq}.json", json.dumps(tty_geometry()))
        atomic(root / f"written-{seq}", hashlib.sha256(data).hexdigest())
    deadline = time.monotonic() + 45
    check = root / "measure-resized-tty"
    while not (root / "stop").exists():
        assert time.monotonic() < deadline
        if check.exists():
            check.unlink()
            atomic(root / "tty-resized.json", json.dumps(tty_geometry()))
        time.sleep(.01)


def command(*argv, timeout=5):
    return subprocess.check_output(argv, timeout=timeout)


def poll(desc, check, child):
    end = time.monotonic() + 15
    while time.monotonic() < end:
        assert child.poll() is None, f"GTK process exited while {desc}"
        result = check()
        if result:
            return result
        time.sleep(.01)
    raise RuntimeError(f"Timed out: {desc}")


def colors(window):
    from PIL import Image
    image = Image.open(io.BytesIO(command("import", "-window", window, "png:-"))).convert("RGB")
    return image, image.getcolors(image.width * image.height)


def witness(window, wanted, expect_size, dump=None):
    image, pixels = colors(window)
    size = image.size
    if expect_size is not None and size != expect_size:
        return None
    count = dict((rgb, n) for n, rgb in pixels)
    other = COLORS[1 - COLORS.index(wanted)]
    if count.get(wanted, 0) > 180 and count.get(other, 0) < 20:
        if dump is not None:
            image.save(dump)
        sha = hashlib.sha256(image.tobytes()).hexdigest()
        return {"exact_marker_pixels": count[wanted], "width": size[0], "height": size[1], "rgb_sha256": sha}
    return None


def memory(pid):
    status = Path(f"/proc/{pid}/status").read_text()
    return {name: int(re.search(rf"(?m)^{name}:\s+(\d+) kB$", status)[1])
            for name in ("VmRSS", "VmHWM")}


def exercise(binary, label, directory, prefix):
    directory.mkdir()
    env = dict(os.environ, GDK_BACKEND="x11", GSK_RENDERER="cairo", GTK_A11Y="none",
               HOME=str(directory), XDG_CONFIG_HOME=str(directory), XDG_CACHE_HOME=str(directory))
    root = directory.resolve()
    log_path = prefix.with_suffix(".gtk.log")
    with log_path.open("wb") as log:
        child = subprocess.Popen([str(binary), str(Path(__file__).resolve()), str(root)], env=env,
                                 stdout=log, stderr=log)
        window = None
        seq = -1
        try:
            def window_id():
                try:
                    return command("xdotool", "search", "--onlyvisible", "--pid", str(child.pid),
                                   "--name", "^Native rectangle prototype$").decode().splitlines()[0]
                except (subprocess.CalledProcessError, IndexError):
                    return None

            window = poll("exact owned GTK window", window_id, child)
            def geometry(label):
                receipt = root / "control-result"
                receipt.unlink(missing_ok=True)
                atomic(root / "control", "snapshot-geometry")
                poll("GTK geometry receipt " + label, receipt.is_file, child)
                report = receipt.read_text()
                assert "grid=" in report and " visible=" in report, report
                prefix.with_suffix("." + label + ".geometry.txt").write_text(report)
                return report.partition(" rows(")[0].strip()

            measurements = []
            for seq in range(ROUNDS):
                start = time.monotonic_ns()
                atomic(root / "advance", str(seq))
                wanted = COLORS[seq % 2]
                dump = prefix.with_suffix(".mixed.png") if seq == 1 else None
                proof = poll(f"native painted marker {seq}", lambda: witness(window, wanted, None, dump), child)
                proof["visible_after_ns"] = time.monotonic_ns() - start
                receipt = root / f"written-{seq}"
                poll("PTY write receipt", receipt.is_file, child)
                expected = payload(seq)
                assert receipt.read_text() == hashlib.sha256(expected).hexdigest()
                tty = json.loads((root / f"tty-{seq}.json").read_text())
                proof.update(memory(child.pid), sequence=seq, warmup=seq == 0,
                             pty_bytes=len(expected), tty_geometry=tty)
                measurements.append(proof)
                if seq == 0:
                    proof["geometry"] = geometry("ascii")
                elif seq == 1:
                    proof["geometry"] = geometry("mixed")
                elif seq == 2:
                    proof["geometry"] = geometry("sparse-fallback")
            command("xdotool", "windowsize", window, "760", "520")
            resized = poll("same last marker after resize", lambda: witness(window, COLORS[0], (760, 520), prefix.with_suffix(".resized.png")), child)
            resized["geometry"] = geometry("resized")
            fitted = re.search(r"grid=\((\d+), (\d+)\)", resized["geometry"])
            assert fitted, resized["geometry"]
            target = tuple(map(int, fitted.groups()))
            def resized_tty():
                result = root / "tty-resized.json"
                if result.exists():
                    tty = json.loads(result.read_text())
                    if (tty["columns"], tty["rows"]) == target:
                        return tty
                    result.unlink()
                request = root / "measure-resized-tty"
                if not request.exists():
                    atomic(request, "1")
                return None
            resized["tty_geometry"] = poll("PTY reached resized grid", resized_tty, child)
            return dict(order_label=label, main_process_memory_kib=memory(child.pid), resize=resized,
                        measurements=measurements)
        except Exception as error:
            report = {
                "role": label,
                "sequence": seq,
                "failure": str(error),
                "completed_writes": {
                    p.name: p.read_text() for p in sorted(root.glob("written-*"))
                    if not p.name.endswith(".tmp")
                },
                "expected_sha256": hashlib.sha256(payload(seq)).hexdigest() if seq >= 0 else None,
            }
            if window is not None and child.poll() is None:
                try:
                    image, pixels = colors(window)
                    image.save(prefix.with_suffix(".failure.png"))
                    report["marker_counts"] = [
                        [list(rgb), dict((color, n) for n, color in pixels).get(rgb, 0)]
                        for rgb in COLORS
                    ]
                except Exception as capture_error:
                    report["capture_failure"] = str(capture_error)
            if window is not None and child.poll() is None and seq >= 0:
                try:
                    result = root / "control-result"
                    result.unlink(missing_ok=True)
                    atomic(root / "control", "diagnose-follow-output")
                    poll("GTK live viewport diagnostic receipt", result.is_file, child)
                    prefix.with_suffix(".viewport.txt").write_text(result.read_text())
                    time.sleep(.2)
                    after, pixels = colors(window)
                    after.save(prefix.with_suffix(".follow-output.png"))
                    report["after_follow_output_marker_counts"] = [
                        [list(rgb), dict((color, n) for n, color in pixels).get(rgb, 0)]
                        for rgb in COLORS
                    ]
                except Exception as follow_error:
                    report["follow_output_diagnostic_failure"] = str(follow_error)
            prefix.with_suffix(".failure.json").write_text(json.dumps(report, indent=2) + "\n")
            print(log_path.read_text(errors="replace")[-4000:], file=sys.stderr)
            raise
        finally:
            atomic(root / "stop", "1")
            child.terminate()
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=5)


def main():
    if len(sys.argv) == 2:
        producer(Path(sys.argv[1]))
        return
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=lambda p: Path(p).resolve())
    parser.add_argument("candidate", type=lambda p: Path(p).resolve())
    parser.add_argument("receipt", type=Path)
    args = parser.parse_args()
    assert os.environ.get("JTERM_PRIVATE_SCROLL_X11") == "1"
    assert os.environ.get("DISPLAY") and os.environ.get("DBUS_SESSION_BUS_ADDRESS")
    for role, executable in (("base", args.base), ("candidate", args.candidate)):
        assert executable.is_file() and os.access(executable, os.X_OK), role
    with tempfile.TemporaryDirectory(prefix="jterm-gtk-scroll-") as scratch:
        results = []
        for index, (role, binary) in enumerate((("base", args.base), ("candidate", args.candidate),
                                                ("candidate", args.candidate), ("base", args.base))):
            try:
                result = exercise(binary, role, Path(scratch) / str(index),
                                  args.receipt.parent / f"{index}-{role}")
            except Exception as error:
                result = dict(order_label=role, failure=str(error))
            results.append(result)
            args.receipt.write_text(json.dumps(results, indent=2) + "\n")
    failures = [entry for entry in results if "failure" in entry]
    if failures:
        raise RuntimeError(f"{len(failures)} native sessions failed: {failures}")
    before, after, second_after, second_before = results
    for control, candidate in ((before, after), (second_before, second_after)):
        pairs = zip(control["measurements"], candidate["measurements"], strict=True)
        for x, y in pairs:
            assert x["rgb_sha256"] == y["rgb_sha256"], (x, y)
        assert control["resize"]["rgb_sha256"] == candidate["resize"]["rgb_sha256"], (control, candidate)
    print(json.dumps(results))


if __name__ == "__main__":
    main()
