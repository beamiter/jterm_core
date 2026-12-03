#!/usr/bin/env python3
"""Real Ember/Frost keys and clicks for isolated Eva draft creation.

The common runner owns the frozen jsh binary, mock provider, protocol relay and
verdict. This adapter never sends Eva/Workspace protocol messages. The real Block
terminal delivers user input to jsh; its production OSC integration reports the
actual failed command. Approving Eva opens each host's ordinary task
composer automatically. Save is one native click and returns without waiting for
the blocked persistence operation.

Buttons are located from captured window pixels with Tesseract. Editable text
is checked exactly through Ctrl+A/C and the private X11 clipboard, including
Unicode and multiline goals. These observations are distinct from the relay's
authoritative SaveEvaDraft and Created evidence. No AT-SPI support is assumed.
"""
import csv
import io
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import termios
import time
import uuid

try:
    from .gtk_ui import (GtkCreationUI, SYSTEM_PYTHON, digest, fact_key, private_environment,
                         read_index, require, update_config, wait_for)
except ImportError:
    from gtk_ui import (GtkCreationUI, SYSTEM_PYTHON, digest, fact_key, private_environment,
                        read_index, require, update_config, wait_for)


APPS = {"ember", "frost"}
HEADINGS = {"ember": "New Agent task", "frost": "New project task"}
SAVE = {"ember": "Create isolated task", "frost": "Create task"}
FAILURE_MARKER = "EVA_DRAFT_CREATION_REAL_SHELL_FAILURE"


def configure_session(session, app, *, shell=None):
    require(app in APPS, "Rust creation supports only Ember and Frost")
    root = private_environment(session.env)
    require(not session.host_processes, "configure Rust creation before launching hosts")
    jsh = Path(session.binaries.get("jsh", "")).resolve(strict=True)
    require(jsh.is_file() and jsh.is_relative_to(root / "bin"),
            "construct NativeSession with the frozen real jsh in args.shell")
    if shell is not None:
        require(digest(shell) == digest(jsh), "requested shell differs from the private frozen jsh")
    path = (root / "config" / app / "config.toml").resolve(strict=True)
    require(path.is_relative_to(root), "application configuration escaped private session")
    values = {
        "shell": str(jsh), "terminal_mode": "block", "restore_session": False,
        "jsh_update_check": "never", "eva_companion_enabled": True,
        "ascii_organism_enabled": False, "experimental_task_sidebar": True,
        "ai_chat_send_on_enter": True, "ai_enabled": True, "ai_share_command_context": True,
    }
    values["ui_font_size" if app == "ember" else "chrome_font_size"] = 14.0
    path.write_text(update_config(path.read_text(), values))
    path.chmod(0o600)
    for key in ("DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "DBUS_SYSTEM_BUS_ADDRESS", "AT_SPI_BUS_ADDRESS",
                "WAYLAND_DISPLAY", "BASH_ENV", "ENV", "PROMPT_COMMAND", "INPUTRC", "JSH_REAL_HOME"):
        session.env.pop(key, None)
    # The real helper can otherwise inherit an external journal path or its own
    # AI settings. The production terminal supplies fresh per-session metadata.
    for key in list(session.env):
        if key.startswith("JSH_"):
            session.env.pop(key)
    session.env.update(GDK_BACKEND="x11", GTK_A11Y="none", LIBGL_ALWAYS_SOFTWARE="1",
                       SHELL=str(jsh), LANG="C.UTF-8", LC_ALL="C.UTF-8",
                       PATH=f"{root / 'bin'}:/usr/bin:/bin")
    session.shell_programs[app] = str(jsh)
    # Cross-adapter runs prepare the receiver first and then the source,
    # before launching either GUI. Keep each successful preparation rather
    # than letting the source erase the receiver's admission marker.
    session._rust_creation_prepared_apps = (
        getattr(session, "_rust_creation_prepared_apps", frozenset()) | {app})
    return {"config": str(path), "sha256": digest(path), "shell": str(jsh),
            "shell_sha256": digest(jsh), "terminal_mode": "block"}


def start_accessibility(session):
    """Common-runner compatibility: no accessibility bridge or user bus is used."""
    private_environment(session.env, display=True)
    return {"method": "captured_window_ocr_and_private_clipboard", "at_spi": False}


def normalized(value):
    return "".join(char.casefold() for char in value if char.isalnum())


def phrase_boxes(tsv, label, *, scale=2, whole_line=False):
    """Return whole-word matches in one OCR line; never join unrelated controls."""
    require(type(scale) is int and scale > 0, "invalid OCR scale")
    wanted = [word for part in label.split() if (word := normalized(part))]
    require(wanted, "empty OCR label")
    lines = {}
    for row in csv.DictReader(io.StringIO(tsv), delimiter="\t"):
        if row.get("level") != "5" or not normalized(row.get("text", "")):
            continue
        left, top, width, height = (int(row[key]) for key in ("left", "top", "width", "height"))
        require(min(left, top) >= 0 and min(width, height) > 0, "invalid OCR word allocation")
        key = tuple(row[key] for key in ("page_num", "block_num", "par_num", "line_num"))
        lines.setdefault(key, []).append((normalized(row["text"]), left, top, width, height))
    matches = []
    for words in lines.values():
        for start in range(len(words) - len(wanted) + 1):
            span = words[start:start + len(wanted)]
            if [word[0] for word in span] != wanted or whole_line and len(words) != len(wanted):
                continue
            left, top = min(word[1] for word in span), min(word[2] for word in span)
            right = max(word[1] + word[3] for word in span)
            bottom = max(word[2] + word[4] for word in span)
            matches.append((left / scale, top / scale, right / scale, bottom / scale))
    return matches


def unique_box(boxes, width, height):
    require(len(boxes) <= 1, "ambiguous rendered control; refusing to guess a click target")
    if not boxes:
        return None
    left, top, right, bottom = boxes[0]
    require(0 <= left < right <= width and 0 <= top < bottom <= height,
            "rendered control is outside the private window")
    return boxes[0]


def toolbar_eva_box(tsv, width, height):
    """The actual native Eva button, only in the captured owned top toolbar."""
    require(width > 0 and height >= 80, "owned Rust frontend window cannot contain its toolbar")
    boxes = [box for box in phrase_boxes(tsv, "Eva", scale=4)
             if box[0] > width * .6 and box[3] < 80]
    box = unique_box(boxes, width, 80)
    require(box is not None, "the owned native toolbar has no unique Eva entry")
    return box


def frost_saved_row_ready(tsv, title, width, height, pane_left, provider):
    """Exact saved title and its Created line in the reviewed pane, not the library."""
    require(isinstance(title, str) and title.strip(), "missing exact saved Frost title")
    providers = {"claude": "Claude", "codex": "Codex", "kimi": "Kimi", "opencode": "OpenCode"}
    require(provider in providers, "unknown saved Frost provider")
    def inside(label, *, whole_line=False):
        boxes = [box for box in phrase_boxes(tsv, label, whole_line=whole_line)
                 if box[0] >= pane_left - 4]
        for box in boxes:
            unique_box([box], width, height)
        return boxes
    if any(inside(label) for label in ("New project task", "Continue draft", "Creating worktree")):
        return False
    title_box = unique_box(inside(title, whole_line=True), width, height)
    if title_box is None:
        return False
    left, _, _, bottom = title_box
    row_gap = max(40, (title_box[3] - title_box[1]) * 4)
    return (any(box[0] >= left - 4 and bottom <= box[1] <= bottom + row_gap
                for box in inside("Created"))
            and bool(inside("Ready to start"))
            and bool(inside("Start " + providers[provider])))


def ember_saved_row_ready(tsv, title, width, height, provider):
    """The exact Created row in Ember's task body, excluding library/Eva text."""
    require(isinstance(title, str) and title.strip(), "missing exact saved Ember title")
    providers = {"claude": "Claude", "codex": "Codex", "kimi": "Kimi", "opencode": "OpenCode"}
    require(provider in providers, "unknown saved Ember provider")
    if any(phrase_boxes(tsv, label) for label in
           ("New Agent task", "Preparing the isolated task", "Create isolated task")):
        return False
    # PSM6 can put the task title and unrelated Eva prose in one OCR line.
    # Restrict words to the real central task body before whole-line matching.
    rows = list(csv.DictReader(io.StringIO(tsv), delimiter="\t"))
    if not rows:
        return False
    output = io.StringIO()
    writer = csv.DictWriter(output, fieldnames=list(rows[0]), delimiter="\t", lineterminator="\n")
    writer.writeheader()
    for row in rows:
        if row.get("level") == "5":
            left = int(row["left"]) / 2
            right = (int(row["left"]) + int(row["width"])) / 2
            if left < width * .2 or right > width * .78:
                continue
        writer.writerow(row)
    body = output.getvalue()
    def boxes(label, **options):
        found = phrase_boxes(body, label, **options)
        for box in found:
            unique_box([box], width, height)
        return found
    candidates = []
    for title_box in boxes(title, whole_line=True):
        left, _, _, bottom = title_box
        gap = max(40, (title_box[3] - title_box[1]) * 4)
        status = [box for box in boxes("Created")
                  if box[0] >= left - 4 and bottom <= box[1] <= bottom + gap]
        if any(abs(p[1] - st[1]) <= 4 for st in status for p in boxes(providers[provider])):
            candidates.append(title_box)
    selected = unique_box(candidates, width, height)
    if selected is None:
        return False
    return (any(selected[3] <= box[1] <= selected[3] + 320 for box in boxes("Ready to start"))
            and any(selected[3] <= box[1] <= selected[3] + 320
                    for box in boxes("Start " + providers[provider])))


def editor_point(box, width, height, *, above=False):
    """Adjacent editors use their freshly rendered production field label."""
    left, top, right, bottom = unique_box([box], width, height)
    line = bottom - top
    x = round(min(left + 80, width - 20))
    y = round(top - max(20, line * 1.5) if above else bottom + max(12, line))
    require(0 <= x < width and 0 <= y < height, "label's editor is outside the private window")
    return x, y


def fresh_failed_fact(document, app, before, started_at_ms):
    require(app in APPS, "unsupported Rust host")
    require(document.get("schema") == 1 and isinstance(document.get("results"), list),
            "unexpected coordinator dialogue-index schema")
    candidates = []
    for row in document["results"]:
        host = row.get("host_id", "")
        if not isinstance(host, str) or not host.startswith(app + "-"):
            continue
        try:
            uuid.UUID(host.removeprefix(app + "-"))
        except ValueError:
            continue
        if row.get("status") != "failed" or fact_key(row) in before:
            continue
        revision, observed = row.get("revision"), row.get("observed_at_ms")
        task = row.get("task_id", "")
        if (type(revision) is not int or revision < 1 or type(observed) is not int or observed < started_at_ms
                or not isinstance(task, str)):
            continue
        pattern = re.escape(host) + (r"-.+-(\d+)" if app == "ember" else r":pane-\d+:task-(\d+)")
        sequence = re.fullmatch(pattern, task)
        # Frost keeps the running task ID and advances revision on completion.
        # Ember uses the same command sequence for its completion observation.
        if not sequence or not 0 < int(sequence[1]) <= revision or (app == "ember" and int(sequence[1]) != revision):
            continue
        candidates.append(row)
    require(len(candidates) <= 1, "more than one new failed Rust shell task; cannot bind the provider offer")
    return dict(candidates[0]) if candidates else None


def reviewed_task_pane_bounds(app, size, reviewed_geometry, left):
    width, height = size
    require(app == "frost" and reviewed_geometry == size
            and type(left) in (int, float) and 4 < left < width,
            "review the current Frost task pane before observing draft absence")
    return (int(left) - 4, 0, width, height)


def window_aligned_ocr(tsv, origin):
    """Keep cropped OCR boxes in the original window coordinate system."""
    reader = csv.DictReader(io.StringIO(tsv), delimiter="\t")
    require(reader.fieldnames is not None and {"left", "top"} <= set(reader.fieldnames),
            "cropped OCR did not contain pixel coordinates")
    output = io.StringIO()
    writer = csv.DictWriter(output, fieldnames=reader.fieldnames, delimiter="\t", lineterminator="\n")
    writer.writeheader()
    for row in reader:
        row["left"] = str(int(row["left"]) + origin[0] * 2)
        row["top"] = str(int(row["top"]) + origin[1] * 2)
        writer.writerow(row)
    return output.getvalue()


class RustCreationUI(GtkCreationUI):
    """Reuse the stdlib private-process/action receipts, never the GTK probe."""
    def __init__(self, session, app, *, instance=None, ocr=None):
        require(app in APPS and app in getattr(session, "_rust_creation_prepared_apps", frozenset()),
                "prepare this private Rust app before creating its UI adapter")
        self.session, self.app, self.instance = session, app, instance or app
        self.root = private_environment(session.env, display=True)
        self.pid, self.window = session.window_pids[self.instance], session.windows[self.instance]
        self.ocr = str(ocr or shutil.which("tesseract") or "")
        self.xclip = shutil.which("xclip")
        require(self.ocr and self.xclip, "Rust creation requires tesseract-ocr and xclip")
        self.directory = self.root / f"creation-ui-{app}-{self.pid}"
        self.directory.mkdir(mode=0o700, exist_ok=False)
        self.actions, self.screenshots = [], {}
        self.source, self.reviewed, self.saved = None, None, False
        self._scroll_point, self._scan_number = None, 0
        self._assert_live()
        self._record("bound_owned_gui", window=str(self.window), input_method="native_keys_and_pixel_located_clicks")

    def _prepare_ocr_frame(self, timeout, *, task_pane=False):
        from PIL import Image, ImageOps
        self._assert_live()
        image, processed = self.directory / "current.png", self.directory / "current-ocr.png"
        self.session.command("import", "-window", str(self.window), str(image), timeout=timeout)
        with Image.open(image) as source:
            self._width, self._height = source.size
            self._ocr_crop = None
            self._current_ocr_scale = 2
            if task_pane:
                # Keep the entire reviewed right pane, including its header,
                # full height and right edge. This is not a label-only crop.
                self._ocr_crop = reviewed_task_pane_bounds(
                    self.app, source.size, getattr(self, "_draft_geometry", None),
                    getattr(self, "_draft_left", None))
                source = source.crop(self._ocr_crop)
            gray = ImageOps.autocontrast(ImageOps.invert(ImageOps.grayscale(source)))
            gray.resize((source.width * 2, source.height * 2)).save(processed)
        return processed

    def _scan(self, *, psm=11, deadline=None, task_pane=False):
        # Use the existing capture and recognition budgets. A timed-out
        # recognition can be sampled once more, from a fresh owned window frame.
        scan_deadline = time.monotonic() + 27
        if deadline is not None:
            scan_deadline = min(scan_deadline, deadline)
        for attempt in range(2):
            capture_timeout = min(15, scan_deadline - time.monotonic())
            if capture_timeout <= 0:
                raise TimeoutError("Window OCR budget expired before a fresh capture")
            processed = self._prepare_ocr_frame(capture_timeout, task_pane=task_pane)
            ocr_timeout = min(12, scan_deadline - time.monotonic())
            if ocr_timeout <= 0:
                raise TimeoutError("Window OCR budget expired before recognition")
            try:
                result = self.session.command(self.ocr, str(processed), "stdout", "--psm", str(psm),
                                              "-c", "tessedit_create_tsv=1", timeout=ocr_timeout)
            except subprocess.TimeoutExpired:
                retry = attempt == 0 and time.monotonic() < scan_deadline
                self._record("rendered_ocr_timeout", psm=psm, retry=retry)
                if not retry:
                    raise
                continue
            self._tsv = result.stdout
            crop = getattr(self, "_ocr_crop", None)
            if crop is not None:
                self._tsv = window_aligned_ocr(self._tsv, crop[:2])
            (self.directory / "current.tsv").write_text(self._tsv)
            self._scan_number += 1
            return

    def _archive_scan(self, label):
        name = f"{len(self.actions):03d}-{label}"
        image, data = self.directory / f"{name}.png", self.directory / f"{name}.tsv"
        shutil.copyfile(self.directory / "current.png", image)
        shutil.copyfile(self.directory / "current.tsv", data)
        self.screenshots[name] = {"path": str(image), "sha256": digest(image)}
        ocr = {"path": str(data), "sha256": digest(data),
               "scale": getattr(self, "_current_ocr_scale", 2)}
        crop = getattr(self, "_ocr_crop", None)
        if crop is not None:
            ocr.update(crop_origin=list(crop[:2]), crop_bounds=list(crop), coordinate_space="window")
        return {"image": self.screenshots[name], "ocr": ocr}

    def _locate(self, label, *, whole_line=False, scroll=False, timeout=25, task_pane=False):
        deadline, attempt = time.monotonic() + timeout, 0
        while time.monotonic() < deadline:
            self._scan(psm=11 if attempt % 2 == 0 else 6, deadline=deadline, task_pane=task_pane)
            box = unique_box(phrase_boxes(self._tsv, label, whole_line=whole_line), self._width, self._height)
            if box:
                return box
            if scroll and attempt % 2:
                x, y = self._scroll_point or (self._width - 35, self._height // 2)
                # First restore the relevant scroll container to its beginning.
                direction, count = ("4", "18") if attempt == 1 else ("5", "3")
                self.session.command("xdotool", "mousemove", "--window", str(self.window), str(x), str(y),
                                     "click", "--repeat", count, "--delay", "35", direction)
            attempt += 1
            time.sleep(.1)
        self._record("rendered_control_missing", label=label, **self._archive_scan("missing-control"))
        raise TimeoutError(f"Actual {self.app} window did not expose {label!r}")

    def _click_point(self, point, label):
        self._assert_live()
        x, y = point
        require(0 <= x < self._width and 0 <= y < self._height, "click escaped the private window")
        evidence = self._archive_scan(label)
        # Iced consumes cursor motion in its event loop. Give that event a
        # separate dispatch before pressing, or the preceding editor can retain focus.
        self.session.command("xdotool", "mousemove", "--window", str(self.window), str(x), str(y),
                             "sleep", ".15", "mousedown", "1", "sleep", ".08", "mouseup", "1", "sleep", ".15")
        return self._record(label, window_x=x, window_y=y, **evidence)

    def _click_label(self, label, action, *, scroll=False):
        left, top, right, bottom = self._locate(label, scroll=scroll)
        return self._click_point((round((left + right) / 2), round((top + bottom) / 2)), action)

    def _editor(self, label, action, *, above=False):
        box = self._locate(label, whole_line=True, scroll=True)
        return self._click_point(editor_point(box, self._width, self._height, above=above), action)

    def _copied_text(self):
        sentinel = f"eva-private-clipboard-{uuid.uuid4()}"
        # xclip owns only this session's Xvfb selection; no user clipboard is read.
        # Its background selection owner inherits stderr. A PIPE would keep
        # communicate() waiting for EOF after the launcher has already exited.
        with (self.directory / "clipboard-write.stderr.log").open("ab") as errors:
            subprocess.run([self.xclip, "-selection", "clipboard", "-in"], input=sentinel, text=True,
                           env=self.session.env, stdout=subprocess.DEVNULL, stderr=errors,
                           check=True, timeout=5)
        # Iced applies SelectAll through its message reducer. A single fast
        # Ctrl+A/C sequence can copy the old empty selection before that update.
        self._keys("ctrl+a")
        time.sleep(.15)
        self._keys("ctrl+c")
        last_copy = time.monotonic()
        def copied():
            nonlocal last_copy
            self._assert_live()
            result = self.session.command(self.xclip, "-selection", "clipboard", "-out", check=False)
            if result.returncode == 0 and result.stdout != sentinel:
                return (result.stdout,)
            # Copy is read-only; retry only this observation while the fresh
            # private sentinel remains. Never repeat typing, approval or Save.
            if time.monotonic() - last_copy >= .25:
                self._keys("ctrl+c")
                last_copy = time.monotonic()
            return None
        value, = wait_for("fresh text copied from the real focused editor", copied)
        return value

    def _shell_ready(self):
        from native_windows import private_shell_ttys
        for tty in private_shell_ttys(Path(self.session.binaries["jsh"]), self.root, (self.app, self.app + "-kitty")):
            try:
                fd = os.open(tty, os.O_RDONLY | os.O_NOCTTY | os.O_NONBLOCK)
                try:
                    if not termios.tcgetattr(fd)[3] & (termios.ICANON | termios.ECHO):
                        return True
                finally:
                    os.close(fd)
            except (OSError, termios.error):
                continue
        return False

    def _submit_source_command(self, command):
        self._assert_live()
        if self.app == "ember":
            # This production fixture waits for real jsh, focuses the visible
            # Block composer and clicks its shell-owned submit button. Legacy
            # terminal_mode=normal is normalized to Block by both hosts.
            self.session.submit_ember_shell(self.instance, command)
            return "ember_block_submit_button"
        require(self.app == "frost", "unsupported source-command input route")
        # Frost's WindowKey path encodes unclaimed text and Enter and writes
        # the resulting bytes to the active session PTY in Block mode too.
        # The subsequent receipt/fact gate proves the real shell accepted it.
        self.session.focus(self.instance)
        self._type(command)
        self._keys("Return")
        return "frost_block_terminal_keys"

    def run_failed_command(self, repository, *, profile=None):
        require(self.source is None, "this UI adapter already submitted its source command")
        repository = Path(repository).resolve(strict=True)
        profile = Path(profile or self.root / "profile").resolve(strict=True)
        require(repository.is_dir() and repository.is_relative_to(self.root)
                and profile.is_relative_to(self.root), "source repository/profile escaped private session")
        before = {fact_key(row) for row in read_index(profile / "dialogue-index.json")["results"]}
        receipt, script = self.directory / "source-command.json", self.root / "bin" / f"eva-draft-source-{self.pid}"
        script.write_text(f"""#!{SYSTEM_PYTHON}
import json, os, time
from pathlib import Path
ancestors, parent = [], os.getppid()
while parent > 1 and len(ancestors) < 16:
    proc = Path(f'/proc/{{parent}}')
    fields = (proc / 'stat').read_text().rsplit(') ', 1)[1].split()
    ancestors.append(dict(pid=parent, executable=os.readlink(proc / 'exe'), start_ticks=int(fields[19])))
    # The bound GUI is the last owner the gate needs to prove.
    if parent == {self.pid}:
        break
    parent = int(fields[1])
time.sleep(.25)
Path({str(receipt)!r}).write_text(json.dumps(dict(pid=os.getpid(), pgid=os.getpgrp(),
    tty=os.ttyname(0), foreground_pgid=os.tcgetpgrp(0), cwd=os.getcwd(),
    ancestors=ancestors, intended_exit_code=7)))
print({FAILURE_MARKER!r}, flush=True)
raise SystemExit(7)
""")
        script.chmod(0o700)
        wait_for("private jsh interactive editor", self._shell_ready, timeout=25)
        started_at_ms = time.time_ns() // 1_000_000
        command = f"cd {shlex.quote(str(repository))} && {shlex.quote(str(script))}"
        route = self._submit_source_command(command)
        self._record("source_command_typed", command=command, script_sha256=digest(script), input_route=route)
        wait_for("actual foreground source command receipt", lambda: receipt.is_file() and receipt.stat().st_size)
        recorded = json.loads(receipt.read_text())
        require(recorded["pgid"] == recorded["foreground_pgid"] and recorded["tty"].startswith("/dev/pts/")
                and recorded["cwd"] == str(repository) and recorded["intended_exit_code"] == 7
                and any(row["pid"] == self.pid for row in recorded["ancestors"])
                and any(row["executable"] == str(self.session.binaries["jsh"]) for row in recorded["ancestors"]),
                "source helper did not execute in this GUI's real foreground jsh terminal")
        wait_for("source helper process exit", lambda: not Path(f"/proc/{recorded['pid']}").exists())
        self.source = {"profile": profile, "before": before, "started_at_ms": started_at_ms,
                       "receipt": recorded, "receipt_path": str(receipt), "repository": str(repository)}
        self.screenshot("real-shell-failure")
        return self._record("source_failure_executed", receipt=recorded, receipt_path=str(receipt), receipt_sha256=digest(receipt))

    def wait_failed_fact(self, profile=None):
        require(self.source is not None, "execute the actual source command before reading its fact")
        profile = Path(profile or self.source["profile"]).resolve(strict=True)
        require(profile == self.source["profile"], "fact profile differs from the source command profile")
        captured = {}
        def observed():
            document = read_index(profile / "dialogue-index.json")
            fact = fresh_failed_fact(document, self.app, self.source["before"], self.source["started_at_ms"])
            if fact:
                captured.update(document=document, fact=fact)
            return fact
        fact = wait_for("coordinator's actual new failed jsh command", observed, timeout=25)
        path = self.directory / "observed-dialogue-index.json"
        path.write_text(json.dumps(captured["document"], ensure_ascii=False, indent=2) + "\n")
        self._record("failed_fact_observed", fact=fact, index_snapshot=str(path), sha256=digest(path))
        return fact

    def _open_native_eva_toolbar(self):
        from PIL import Image, ImageOps
        # Use the visible native Eva action shared by both Rust frontends.
        # Capture and click both recheck the live owned PID/executable/runtime.
        self._assert_live()
        image = self.directory / "current.png"
        self.session.command("import", "-window", str(self.window), str(image), timeout=15)
        crop = self.directory / "eva-toolbar.png"
        data = self.directory / "eva-toolbar.tsv"
        with Image.open(image) as source:
            self._width, self._height = source.size
            require(self._height >= 80, "owned Rust frontend window cannot contain its toolbar")
            pixels = ImageOps.invert(ImageOps.grayscale(source.crop((0, 0, source.width, 80))))
            pixels.point(lambda value: 0 if value < 150 else 255).resize((source.width * 4, 320)).save(crop)
        result = self.session.command(self.ocr, str(crop), "stdout", "--psm", "11",
                                      "-c", "tessedit_create_tsv=1", timeout=12)
        data.write_text(result.stdout)
        full_frame = self.directory / "eva-toolbar-full-frame.png"
        shutil.copyfile(image, full_frame)
        (self.directory / "current.tsv").write_text(result.stdout)
        self._current_ocr_scale = 4
        self._ocr_crop = (0, 0, self._width, 80)
        left, top, right, bottom = toolbar_eva_box(result.stdout, self._width, self._height)
        self._record("native_eva_toolbar_observed", box=[left, top, right, bottom],
                     full_frame={"path": str(full_frame), "sha256": digest(full_frame)},
                     image={"path": str(crop), "sha256": digest(crop)},
                     ocr={"path": str(data), "sha256": digest(data), "scale": 4},
                     crop_bounds=[0, 0, self._width, 80])
        self._click_point((round((left + right) / 2), round((top + bottom) / 2)),
                          "open_native_eva_toolbar")

    def open_work_card(self):
        self.session.focus(self.instance)
        self._open_native_eva_toolbar()
        self._scroll_point = None
        self._locate("Ask Eva Enter to send", scroll=True)
        self.screenshot("eva-work-card")

    def send_message(self, text):
        require(isinstance(text, str) and text.strip() and "\n" not in text and len(text) <= 4000,
                "creation dialogue requires one bounded text line")
        self._click_label("Ask Eva Enter to send", "eva_message_focused", scroll=True)
        self._keys("ctrl+a")
        self._type(text)
        require(self._copied_text() == text, "actual unsent Eva question differs")
        self.screenshot("eva-question-before-send")
        self._click_label("Send to Eva", "eva_question_send_clicked", scroll=True)
        return self._record("eva_question_sent", text=text)

    def approve(self):
        return self._click_label("Approve", "eva_proposal_approve_clicked", scroll=True)

    def _draft_heading(self):
        if self.app == "frost":
            # Older supported Frost revisions retain Eva over the inspector
            # after accepting a handoff. Close only that visibly owned card;
            # newer revisions already reveal the composer and need no toggle.
            for psm in (11, 6):
                self._scan(psm=psm)
                heading = unique_box(phrase_boxes(self._tsv, HEADINGS[self.app]), self._width, self._height)
                if heading:
                    return heading
                card = unique_box(phrase_boxes(self._tsv, "Ask Eva Enter to send"), self._width, self._height)
                if card:
                    close = unique_box(phrase_boxes(self._tsv, "Close", whole_line=True), self._width, self._height)
                    if close:
                        self._click_point((round((close[0] + close[2]) / 2), round((close[1] + close[3]) / 2)),
                                          "eva_card_closed_to_reveal_draft")
                        break
        return self._locate(HEADINGS[self.app], scroll=True)

    def _select_provider(self):
        if self.app != "frost":
            return self._click_label("Claude", "draft_provider_selected", scroll=True)
        # Filled Iced buttons can disappear in full-window OCR. Their real
        # provider row is directly above this unique rendered field label.
        label = self._locate("Validation command (optional)", scroll=True)
        from PIL import Image, ImageOps
        left, top, _, bottom = label
        region = (max(0, int(left) - 4), max(0, int(top - max(40, (bottom - top) * 3.5))),
                  self._width, max(1, int(top) - 4))
        require(region[0] < region[2] and region[1] < region[3], "invalid rendered provider row")
        image = self.directory / "current.png"
        processed = self.directory / "provider-row-ocr.png"
        with Image.open(image) as source:
            crop = ImageOps.grayscale(source.crop(region)).point(lambda value: 255 if value > 100 else 0)
            crop.resize((crop.width * 2, crop.height * 2)).save(processed)
        result = self.session.command(self.ocr, str(processed), "stdout", "--psm", "11",
                                      "-c", "tessedit_create_tsv=1", timeout=12)
        boxes = phrase_boxes(result.stdout, "Claude")
        box = unique_box(boxes, region[2] - region[0], region[3] - region[1])
        require(box is not None, "rendered Frost provider row did not expose one exact Claude button")
        evidence = self.directory / "provider-row.tsv"
        evidence.write_text(result.stdout)
        self._record("provider_row_observed", region=list(region), threshold=100,
                     ocr={"path": str(evidence), "sha256": digest(evidence)},
                     processed={"path": str(processed), "sha256": digest(processed)})
        return self._click_point((round(region[0] + (box[0] + box[2]) / 2),
                                  round(region[1] + (box[1] + box[3]) / 2)), "draft_provider_selected")

    def review_draft(self, handoff, repository):
        require(isinstance(handoff, dict) and isinstance(handoff.get("operation_id"), str)
                and handoff["operation_id"] and isinstance(handoff.get("title"), str)
                and isinstance(handoff.get("goal"), str), "review needs the observed original AgentHandoff")
        repository = Path(repository).resolve(strict=True)
        require(repository.is_dir() and repository.is_relative_to(self.root), "draft repository escaped private session")
        heading = self._draft_heading()
        self._draft_left = heading[0]
        self._draft_geometry = (self._width, self._height)
        self._scroll_point = (round(min(heading[0] + 120, self._width - 30)), self._height // 2)
        self._editor("Task title" if self.app == "ember" else "Project folder", "task_title_focused", above=self.app == "frost")
        title = self._copied_text()
        require(title == handoff["title"], "actual task title differs from the observed Eva handoff")
        if self.app == "frost":
            goal_label = self._locate("Goal", whole_line=True, scroll=True)
            left, top, right, bottom = goal_label
            # Iced's editor has an inset below its border. A click only 12px
            # below the small OCR glyph can hit that border and retain title focus.
            point = (round(min(left + 80, self._width - 20)),
                     round(bottom + max(24, (bottom - top) * 2)))
            self._click_point(point, "task_goal_focused")
        else:
            self._editor("Goal and acceptance criteria", "task_goal_focused")
        goal = self._copied_text()
        require(goal == handoff["goal"], "actual task goal differs from the observed Eva handoff")
        self._editor("Project directory" if self.app == "ember" else "Project folder", "repository_field_focused")
        if self._copied_text() != str(repository):
            self._type(str(repository))  # Ctrl+A from the copy still selects the existing field.
        require(self._copied_text() == str(repository), "actual composer repository differs from private fixture")
        # Provider choice is an explicit draft edit, never a Start action.
        self._select_provider()
        # Frost's task pane and the adjacent terminal can share a text line in
        # full-window recognition. Only the pane we just reviewed owns Save.
        self._locate(SAVE[self.app], scroll=True, task_pane=self.app == "frost")
        self.reviewed = handoff["operation_id"]
        self.screenshot("eva-draft-before-save")
        return self._record("exact_handoff_draft_reviewed", operation_id=self.reviewed,
                            title=title, goal=goal, repository=str(repository), provider="claude")

    def draft_visible(self, *, timeout=15):
        # A blank/unreadable capture must not become evidence of absence. Both
        # OCR layouts must show the existing task workspace without its draft.
        workspace = "Agent tasks" if self.app == "ember" else "Agent workspace"
        def in_task_pane(label):
            boxes = phrase_boxes(self._tsv, label)
            left = getattr(self, "_draft_left", None)
            if self.app == "frost" and left is not None:
                # The library and inspector both say Agent workspace. Use only
                # the pane revealed and exactly reviewed before the Save click.
                boxes = [box for box in boxes if box[0] >= left - 4]
            return unique_box(boxes, self._width, self._height)
        deadline = time.monotonic() + timeout
        while True:
            observed_workspace = []
            for psm in (11, 6):
                self._scan(psm=psm, task_pane=self.app == "frost", deadline=deadline)
                if self.app == "frost":
                    require(getattr(self, "_draft_left", None) is not None
                            and getattr(self, "_draft_geometry", None) == (self._width, self._height),
                            "review the current Frost task pane before observing draft absence")
                visible = in_task_pane(HEADINGS[self.app]) is not None
                if self.app == "frost":
                    visible |= in_task_pane("Continue draft") is not None
                if visible:
                    self._record("draft_visibility_observed", visible=True, **self._archive_scan("draft-present"))
                    return True
                observed_workspace.append(in_task_pane(workspace) is not None)
            if all(observed_workspace):
                self._record("draft_visibility_observed", visible=False, **self._archive_scan("draft-absent"))
                return False
            require(time.monotonic() < deadline,
                    "cannot establish draft absence from an unreadable task workspace")
            # Frost's transient success toast can occlude the inspector. Wait
            # for actual readable pixels; a dark/blank frame proves no absence.
            time.sleep(.1)

    def wait_for_saved_draft_absence(self, saved_title, saved_provider):
        require(self.app in ("ember", "frost") and self.saved,
                "observe successful Rust Save only after its exact single Save click")
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            # Share one existing observation budget with strict absence and the
            # fresh exact-title/Created check. Never extend it with another wait.
            remaining = deadline - time.monotonic()
            if not self.draft_visible(timeout=remaining):
                # Use the fresh second layout from the strict absence check,
                # which already captured and archived the complete task pane.
                ready = (frost_saved_row_ready(self._tsv, saved_title, self._width, self._height, self._draft_left, saved_provider)
                         if self.app == "frost" else ember_saved_row_ready(
                             self._tsv, saved_title, self._width, self._height, saved_provider))
                if ready:
                    self._record("successful_save_ui_observed", draft_visible=False,
                                 saved_title=saved_title, saved_provider=saved_provider, created_row=True,
                                 **self._archive_scan("save-completed-before-replay"))
                    return False
            time.sleep(.1)
        raise TimeoutError("Timed out waiting for Rust successful Save UI completion")

    def save(self):
        require(self.reviewed is not None and not self.saved, "review the exact Eva draft before its single Save click")
        left, top, right, bottom = self._locate(SAVE[self.app], scroll=True, task_pane=self.app == "frost")
        self.saved = True
        receipt = self._click_point((round((left + right) / 2), round((top + bottom) / 2)), "create_task_clicked")
        # No post-click GUI observation: the relay may intentionally hold Save.
        return {**receipt, "operation_id": self.reviewed, "persistence_confirmed": False}
