"""Exercise canonical foreground input after a background terminal launch.

The desktop driver owns the private display. Only the small exec wrapper
changes its signal state. The PTY fixture inspects what the terminal
actually gave it before doing any reads, without installing a signal handler.
"""
import json
import os
from pathlib import Path
import shlex
import signal
import sys
import termios


SIGNALS = (signal.SIGINT, signal.SIGQUIT)


def state():
    mask = signal.pthread_sigmask(signal.SIG_BLOCK, [])
    return {
        "pid": os.getpid(),
        "ignored": [s.name for s in SIGNALS if signal.getsignal(s) == signal.SIG_IGN],
        "blocked": [s.name for s in SIGNALS if s in mask],
    }


def record(out, phase, data):
    path = out / f"job-{phase}.json"
    temporary = path.with_suffix(".tmp")
    temporary.write_text(json.dumps(data) + "\n")
    temporary.replace(path)


def launcher(out, binary):
    # exec preserves the PID so the receipt can be checked against Popen.
    command = [sys.executable, str(Path(__file__).resolve()), str(out), str(binary)]
    path = out / "background-launch"
    path.write_text("#!/bin/sh\nexec " + shlex.join(command) + ' "$@"\n')
    path.chmod(0o700)
    return path


def launch(out, argv):
    for number in SIGNALS:
        signal.signal(number, signal.SIG_IGN)
    signal.pthread_sigmask(signal.SIG_BLOCK, SIGNALS)
    record(out, "launcher", state())
    os.execv(argv[0], argv)


def foreground():
    return os.tcgetpgrp(0) == os.getpgrp()


def reader(out, rounds, marker):
    """Run on a real controlling PTY, preserving its original line discipline."""
    settings = termios.tcgetattr(0)
    record(out, "child", dict(state(), foreground=foreground(),
                              isig=bool(settings[3] & termios.ISIG),
                              canonical=bool(settings[3] & termios.ICANON),
                              intr=settings[6][termios.VINTR].hex()))
    os.write(1, marker)
    (out / "ready").touch()
    for number in range(1, rounds + 1):
        first = os.read(0, 256)
        try:
            record(out, f"{number}-reading", dict(pid=os.getpid(), data=first.hex()))
            unexpected = os.read(0, 256)
        except KeyboardInterrupt:
            record(out, f"{number}-interrupt", dict(pid=os.getpid(), foreground=foreground()))
        else:
            record(out, f"{number}-interrupt", dict(pid=os.getpid(), data=unexpected.hex()))
            break
        last = os.read(0, 256)
        record(out, f"{number}-resumed", dict(pid=os.getpid(), data=last.hex()))
    # Keep the same process alive for the final screenshot and driver cleanup.
    signal.pause()


def check_state(parent, child, app_pid):
    names = [s.name for s in SIGNALS]
    if (not isinstance(app_pid, int) or app_pid <= 1
            or parent != dict(pid=app_pid, ignored=names, blocked=names)):
        raise ValueError(f"Launcher did not ignore and block both signals: {parent}")
    pid = child.get("pid") if isinstance(child, dict) else None
    if (not isinstance(pid, int) or pid <= 1 or pid == app_pid
            or child != dict(pid=pid, ignored=[], blocked=[], foreground=True,
                             canonical=True, isig=True, intr="03")):
        raise ValueError(f"Expected a fresh foreground PTY with Ctrl+C enabled: {child}")


def exercise(out, desktop, app, args, wait_for):
    def receipt(phase):
        path = out / f"job-{phase}.json"
        wait_for(path.is_file, f"job control {phase}", app, timeout=args.timeout)
        return json.loads(path.read_text())

    parent, child = receipt("launcher"), receipt("child")
    check_state(parent, child, app.pid)
    pid = child["pid"]

    def check(number, phase, **expected):
        actual = receipt(f"{number}-{phase}")
        if actual != dict(pid=pid, **expected):
            raise RuntimeError(f"Wrong PTY receipt at {number}-{phase}: {actual}")

    def send(number, prefix, phase):
        text = f"{prefix}{number}"
        desktop.type(text, delay="40")
        desktop.key("Return")
        check(number, phase, data=(text + "\n").encode().hex())

    for number in range(1, args.rounds + 1):
        send(number, "preflight", "reading")
        desktop.key("ctrl+c")
        check(number, "interrupt", foreground=True)
        send(number, "resume", "resumed")
    desktop.screenshot("job-resumed")
    return dict(passed=args.rounds, total=args.rounds, backend=args.backend, mode=args.mode,
                pid=app.pid, window=desktop.window, launcher=parent, foreground=child)


if __name__ == "__main__":
    launch(Path(sys.argv[1]), sys.argv[2:])
