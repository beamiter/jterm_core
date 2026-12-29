#!/usr/bin/env python3
"""Run a Linux desktop regression suite against the supplied terminal binaries.

Each case owns a fresh Xvfb or headless Sway display, profile and output directory. Run serially
so the keyboard tests do not compete with a renderer in another test. Preserve
failed logs and continue to the other cases and hosts.
"""
import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
HOSTS = {"forge", "anvil", "ember", "frost", "aether"}
# Keep a complete, ordered contract independent of any captured report.
# Fixture tests compare these lists with the commands each probe dispatches.
QUICK_SELECT_CASES = (
    "filtered slot url artifact anchor boundary frozen refreshed manual-refresh mixed locations "
    "bare-paths file-names unicode-name mixed-paths anchor-name no-paths grep grep-address "
    "explicit-port service excluded-service invalid-service span-json excluded invalid-line "
    "grid-only no-history invalid-source trace-lines rust-location jvm-location quoted-location "
    "invalid-column concealed-frame empty"
).split()
HISTORY_CASES = "history history-name history-path not-grid concealed partial-line".split()
HOLD_CASES = "slot names paths json lines enter".split()


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def cases(args, name, executable):
    target = f"{name}={executable}"
    display = ["--backend", args.backend]
    if name == "ember":
        display.extend(["--ember-renderer", args.ember_renderer])
    if args.backend == "wayland":
        display.extend(["--pointer-client", args.pointer_client])
    yield "typing", [HERE / "native-pty-burst-smoke.py", *display, target]
    if args.job_control:
        for mode in ("block", "chat"):
            yield f"job-{mode}", [HERE / "native-pty-burst-smoke.py", *display, "--mode", mode,
                                  "--job-control", "--rounds", "2", target]
    yield "quick-select", [HERE / "native-quick-select-smoke.py", *display, target]
    if args.extended_quick_select:
        yield "quick-select-history", [HERE / "native-quick-select-smoke.py", *display, "--history", target]
        yield "quick-select-hold", [HERE / "native-quick-select-hold-smoke.py", *display, target]
    if args.codex:
        for feature in ("merge-excerpts", "cold-edit-files"):
            visible = ["--require-visible-followup"] if (feature == "cold-edit-files"
                        and getattr(args, "require_visible_followup", False)) else []
            yield feature, [HERE / "native-codex-sidebar-smoke.py", *display, "--codex", args.codex,
                            "--responses-fixture", args.responses_fixture, "--" + feature, *visible, target]
    if args.jvide_root:
        command = [args.jvide_root / "test/terminal_native.py", name, "--binary", executable, "--terminal"]
        if args.backend == "wayland":
            command.extend(["--wayland", "--input-fixtures", args.pointer_client.parent])
            if args.terminal_ime:
                command.append("--terminal-ime")
        yield "jvide", command


def check_report(directory, case, host, digest, backend="x11", terminal_ime=False,
                 require_visible_followup=False):
    filename = "result.json" if case == "jvide" else "summary.json"
    report = json.loads((directory / filename).read_text())
    if backend == "wayland" and "xwayland disable" not in (directory / "sway.conf").read_text().splitlines():
        raise ValueError("the test compositor must disable Xwayland")
    if case == "jvide":
        # The upstream test also supports older hosts. Here the JVide title
        # offer and the palette from this exact local pane are required.
        if report["host"] != host or report["display"] != backend:
            raise ValueError("unexpected JVide host or display")
        required = {"Chinese edit", "saved Chinese text", "jvide reopened at 4:5",
                    "same shell and cwd after :wq", "same shell and cwd after :cq 7",
                    "vim-status exit status 0", "jvide-status exit status 7"}
        if backend == "wayland":
            required.update({"terminal press landed on line 4", "terminal drag across blank rows", "leave visual"})
        if terminal_ime:
            required.update({"Wayland candidate anchor follows the terminal caret",
                             "visible preedit without editing the buffer",
                             "single terminal Chinese IME commit", "undo one terminal IME commit"})
            if backend != "wayland" or report["ime"]["changed_pixels"] <= 0:
                raise ValueError("missing visible Wayland preedit")
        if not required.issubset(report["checks"]):
            raise ValueError("incomplete JVide edit, reopen or shell exit checks")
        for session in ("vim", "jvide"):
            tty = report[session]
            if not (str(tty["host"]).lower() == host and tty["project"] and tty["tui"]
                    and tty["bridge"] is False and tty["title_offer"] and tty["title_sync"] and tty["focus"]
                    and tty["host_background"] in ("light", "dark")
                    and tty["background"] == tty["host_background"]):
                raise ValueError(f"{session} did not inherit title, focus and background support")
    elif case in ("job-block", "job-chat"):
        from native_job_control import check_state
        row = report[host]
        if (row["binary_sha256"] != digest or row.get("error")
                or row["mode"] != case.removeprefix("job-") or row["backend"] != backend
                or row["passed"] != 2 or row["total"] != 2):
            raise ValueError("incomplete job control test or inconsistent binary")
        check_state(row["launcher"], row["foreground"], row["pid"])
        pid = row["foreground"]["pid"]
        for number in (1, 2):
            expected = {"reading": dict(data=f"preflight{number}\n".encode().hex()),
                        "interrupt": dict(foreground=True),
                        "resumed": dict(data=f"resume{number}\n".encode().hex())}
            for phase, fields in expected.items():
                path = directory / host / f"job-{number}-{phase}.json"
                if json.loads(path.read_text()) != dict(pid=pid, **fields):
                    raise ValueError(f"inconsistent PTY receipt at {number}-{phase}")
    elif case in ("typing", "quick-select", "quick-select-history", "quick-select-hold"):
        row = report[host]
        if row["binary_sha256"] != digest or row.get("error"):
            raise ValueError("failed probe or inconsistent binary")
        if case == "typing":
            # One round covers five bursts, including navigation and key hold.
            if not (row["passed"] == row["total"] == 5
                    and row["expected_bytes"] == row["received_bytes"] > 0):
                raise ValueError("incomplete keyboard delivery")
            if backend == "wayland" and not (row["expected_bytes"] == 1092
                                             and row["hold_repeats"] >= 2 and row["hold_released"] is True):
                raise ValueError("missing Wayland keyboard repeat or release")
        elif case == "quick-select-history":
            if row["passed"] != HISTORY_CASES or row["focus_returned"] is not True:
                raise ValueError("incomplete history selection or shell focus checks")
        elif case == "quick-select-hold":
            repeats = row["bare_repeats"]
            if (row["passed"] != HOLD_CASES or not isinstance(repeats, dict)
                    or set(repeats) != {"1", "n", "Return"}
                    or not all(type(n) is int and n >= 2 for n in repeats.values())):
                raise ValueError("incomplete shortcut holds or missing bare key repeats")
            # One initial probe, each bare press plus its repeats, then a
            # fresh press and a sentinel after every held shortcut.
            expected = 1 + len(repeats) + sum(repeats.values()) + 2 * len(HOLD_CASES)
            if row["pty_bytes"] != expected:
                raise ValueError("inconsistent PTY byte count after held shortcuts")
        # Quick Select probes the PTY before the first dialog and after each case.
        elif row["passed"] != QUICK_SELECT_CASES or row.get("pty_bytes") != len(QUICK_SELECT_CASES) + 1:
            raise ValueError("incomplete Quick Select or PTY focus checks")
    else:
        row = report["frontends"][host]
        if report.get("backend", "x11") != backend:
            raise ValueError("incorrect sidebar backend")
        if row["status"] != "pass" or row["sha256"] != digest or row.get("error"):
            raise ValueError("sidebar failure or inconsistent binary")
        # The sidebar runner emits status=pass for several distinct workflows.
        # Verify that the requested one ran to completion.
        if case == "merge-excerpts":
            checks = ("merge_adjacent", "merge_overlap", "export_preserved_slots",
                      "slot_reused", "merge_preserved_clipboard", "drop_merged")
            if row.get("merged_lines") != [42, 49]:
                raise ValueError("unexpected merged excerpt range")
        elif case == "cold-edit-files":
            checks = ("returned_to_codex", "same_cli_pty", "followup_received", "clipboard_preserved")
            if require_visible_followup:
                checks += ("followup_visible",)
                for filename in ("cold-before-followup.png", "cold-followup-visible.png"):
                    if not (directory / host / filename).is_file():
                        raise ValueError(f"missing visible follow-up frame {filename}")
            selection = row.get("cold_edit_selection")
            if not isinstance(selection, str) or not selection.strip():
                raise ValueError("missing cold editor selection")
        else:
            raise ValueError(f"unknown desktop case {case}")
        for key in checks:
            if row.get(key) is not True:
                raise ValueError(f"{case} did not confirm {key}")
    if case != "jvide":
        if row.get("backend", report.get("backend", "x11")) != backend:
            raise ValueError("incorrect frontend backend")
        if backend == "wayland":
            from native_wayland_desktop import check_surface
            check_surface(directory, host, row)


def driver_environment():
    # The child runners set these markers when they re-exec inside Xvfb.
    # Even a nested launch must allocate a new display and clipboard.
    environment = os.environ.copy()
    for key in ("JTERM_PRIVATE_PTY_TEST", "JTERM_PRIVATE_QUICK_SELECT_TEST",
                "JTERM_PRIVATE_CLIPBOARD_TEST", "DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "SWAYSOCK",
                "DBUS_SESSION_BUS_ADDRESS", "PYTHONOPTIMIZE"):
        environment.pop(key, None)
    return environment


@contextlib.contextmanager
def vim_environment(destination):
    # xdotool normally unmaps temporary Unicode keysyms immediately after
    # sending a key. A busy GTK/WebKit client can look them up too late.
    # JVide creates its own Xvfb. Set the two keys used for "中文" there,
    # once a client is connected, before execing the selected real Vim.
    vim = os.environ.get("VIM9_TEST_VIM") or shutil.which("vim", path="/usr/local/bin:/usr/bin:/bin")
    xmodmap = shutil.which("xmodmap")
    xvfb = shutil.which("Xvfb")
    if not vim or not xmodmap or not xvfb:
        raise FileNotFoundError("the JVide case needs Vim 9.1+, Xvfb and xmodmap")
    with tempfile.TemporaryDirectory(dir=destination.parent) as tmp:
        # JVide prepends the Vim directory to its private PATH. Keep that
        # display alive between xdotool's first window query and GTK/winit
        # connecting, even if the query was the last X11 client.
        display = Path(tmp) / "Xvfb"
        display.write_text(f'#!/bin/sh\nexec {shlex.quote(xvfb)} -noreset "$@"\n')
        display.chmod(0o700)
        launcher = Path(tmp) / "vim"
        launcher.write_text(f"""#!/bin/sh
set -eu
test "$TEST_TERMINAL" = 1
test "$TEST_ROOT" = {shlex.quote(str(destination / "project"))}
case "$DISPLAY" in :[0-9]*) ;; *) exit 1;; esac
{shlex.quote(xmodmap)} -e 'keycode 248 = U4E2D' -e 'keycode 230 = U6587'
exec {shlex.quote(str(Path(vim).resolve(strict=True)))} "$@"
""")
        launcher.chmod(0o700)
        yield dict(driver_environment(), VIM9_TEST_VIM=str(launcher))


def run(args, targets):
    os.umask(0o077)
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    summary = {}
    failed = False
    for name, binary in targets.items():
        digest = sha256(binary)
        results = {}
        summary[name] = {"binary_sha256": digest, "backend": args.backend, "cases": results}
        folder = output / name
        folder.mkdir()
        for case, command in cases(args, name, binary):
            destination = folder / case
            try:
                environment = (vim_environment(destination) if case == "jvide" and args.backend == "x11"
                               else contextlib.nullcontext(driver_environment()))
                with (folder / f"{case}.log").open("x") as log, environment as env:
                    subprocess.run([sys.executable, "-B", *command, "--output", destination],
                                   stdout=log, stderr=subprocess.STDOUT, env=env, check=True)
                check_report(destination, case, name, digest, args.backend, args.terminal_ime,
                             getattr(args, "require_visible_followup", False))
                if sha256(binary) != digest:
                    raise ValueError("binary changed during test")
                results[case] = {"status": "pass"}
            except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as exc:
                results[case] = {"status": "fail", "reason": str(exc)}
                failed = True
            print(name, case, results[case]["status"], flush=True)
            (output / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    return int(failed)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True, help="new evidence directory")
    parser.add_argument("--backend", choices=("x11", "wayland"), default="x11")
    parser.add_argument("--job-control", action="store_true",
                        help="also interrupt and resume foreground input in Block and Chat (Aether needs jsh)")
    parser.add_argument("--extended-quick-select", action="store_true",
                        help="also exercise completed history and held shortcuts (Aether needs jsh)")
    parser.add_argument("--ember-renderer", choices=("wgpu", "glow"), default="wgpu")
    parser.add_argument("--pointer-client", type=Path, help="Wayland native-pointer beside native-keyboard")
    parser.add_argument("--terminal-ime", action="store_true", help="also verify Wayland preedit and commit in JVide")
    parser.add_argument("--codex", type=Path, help="also run sidebar merge and cold editor tests")
    parser.add_argument("--require-visible-followup", action="store_true",
                        help="with --codex, require exact second reply OCR in native window")
    parser.add_argument("--responses-fixture", type=Path,
                        default=HERE.parents[1] / "frost/scripts/native_codex_responses_fixture.py")
    parser.add_argument("--jvide-root", type=Path, help="also run JVide's ordinary shell test")
    parser.add_argument("frontends", nargs="+", metavar="NAME=PATH")
    args = parser.parse_args()
    if args.require_visible_followup and (not args.codex or not shutil.which("tesseract")):
        parser.error("--require-visible-followup needs --codex and Tesseract with English data")
    if args.terminal_ime and (not args.jvide_root or args.backend != "wayland"):
        parser.error("--terminal-ime requires --backend wayland and --jvide-root")
    if args.backend == "wayland":
        if not args.pointer_client or args.pointer_client.name != "native-pointer":
            parser.error("provide --pointer-client with the path to native-pointer")
        args.pointer_client = args.pointer_client.absolute()
        clients = ["native-pointer", "native-keyboard"]
        if args.terminal_ime:
            clients.append("native-ime-client")
        for name in clients:
            client = args.pointer_client.with_name(name)
            if not client.is_file() or not os.access(client, os.X_OK):
                parser.error(f"missing executable fixture {client}")
    elif args.pointer_client:
        parser.error("--pointer-client requires --backend wayland")
    if args.codex and not (args.codex.is_file() and os.access(args.codex, os.X_OK)
                           and args.responses_fixture.is_file()):
        parser.error("provide an executable Codex CLI and the local responses fixture")
    if args.jvide_root and not (args.jvide_root / "test/terminal_native.py").is_file():
        parser.error("provide a JVide checkout with test/terminal_native.py")
    targets = {}
    for arg in args.frontends:
        name, _, path = arg.partition("=")
        if name not in HOSTS or name in targets or not Path(path).is_file() or not os.access(path, os.X_OK):
            parser.error(f"invalid frontend {arg!r}")
        targets[name] = Path(path).resolve()
    if args.job_control and "aether" in targets and not shutil.which("jsh"):
        parser.error("Aether job control tests require jsh on PATH")
    return run(args, targets)


if __name__ == "__main__":
    sys.exit(main())
