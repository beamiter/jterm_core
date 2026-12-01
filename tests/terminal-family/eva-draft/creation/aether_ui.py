#!/usr/bin/env python3
"""Real WebKit controls for Aether's isolated Eva task creation acceptance.

All writes use the existing WebDriver's native element input. JavaScript only
reads the real page and its controls; no Tauri command or operation is injected.
The coordinator index is read after a real foreground command exits with 7.
"""
import json
import os
from pathlib import Path
import re
import shlex
import time
import uuid

from gtk_ui import (digest, fact_key, private_environment, read_index, require,
                    update_config, wait_for)


def configure_session(session, app):
    require(app == "aether", "Aether UI only supports Aether")
    root = private_environment(session.env)
    require(not session.host_processes and "jsh" in session.binaries,
            "Configure a real frozen jsh before launching Aether")
    shell = Path(session.binaries["jsh"]).resolve(strict=True)
    require(shell.is_file() and shell.is_relative_to(root / "bin"),
            "Aether's frozen jsh must be the private binary copy")
    for name in ("DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "DBUS_SYSTEM_BUS_ADDRESS",
                 "AT_SPI_BUS_ADDRESS", "WAYLAND_DISPLAY", "BASH_ENV", "ENV"):
        session.env.pop(name, None)
    # jsh honors startup-home, journal-path and AI overrides independently of
    # HOME/XDG. Never inherit those from the caller's desktop shell.
    for name in list(session.env):
        if name.startswith("JSH_"):
            session.env.pop(name)
    session.env.update(GDK_BACKEND="x11", GSK_RENDERER="cairo", GTK_A11Y="none",
                       LIBGL_ALWAYS_SOFTWARE="1", TAURI_WEBVIEW_AUTOMATION="true",
                       SHELL=str(shell), LANG="C.UTF-8", PATH=f"{root / 'bin'}:/usr/bin:/bin")
    config = (root / "config/aether/config.toml").resolve(strict=True)
    require(config.is_relative_to(root), "Aether configuration escaped the private session")
    config.write_text(update_config(config.read_text(), {
        "eva_companion_enabled": True, "jsh_update_check": "never", "restore_session": False,
    }))
    config.chmod(0o600)
    session._aether_creation_prepared = True
    return {"config": str(config), "sha256": digest(config), "shell": str(shell), "shell_sha256": digest(shell)}


def fresh_failed_fact(document, before, started_at_ms):
    require(document.get("schema") == 1 and isinstance(document.get("results"), list),
            "unexpected coordinator dialogue-index schema")
    found = []
    for row in document["results"]:
        host, task = row.get("host_id", ""), row.get("task_id", "")
        if not isinstance(host, str) or not host.startswith("aether-"):
            continue
        try:
            uuid.UUID(host.removeprefix("aether-"))
        except ValueError:
            continue
        if row.get("status") != "failed" or fact_key(row) in before:
            continue
        if (type(row.get("revision")) is not int or row["revision"] < 1
                or type(row.get("observed_at_ms")) is not int or row["observed_at_ms"] < started_at_ms
                or not isinstance(task, str) or not task.startswith(host + "-")):
            continue
        # Aether's context revision and shell command sequence are different
        # counters; the task-id suffix is not required to equal the revision.
        found.append(row)
    require(len(found) <= 1, "ambiguous new Aether failed shell facts")
    return dict(found[0]) if found else None


class AetherCreationUI:
    def __init__(self, session, app, *, instance=None):
        require(app == "aether" and getattr(session, "_aether_creation_prepared", False),
                "configure the private Aether fixture before binding its UI")
        self.session, self.app, self.instance = session, app, instance or app
        self.root = private_environment(session.env, display=True)
        self.pid, self.window = session.window_pids[self.instance], session.windows[self.instance]
        self.driver = session.aether_driver
        require(self.driver is not None, "actual WebKit driver is missing")
        self.directory = self.root / f"creation-ui-aether-{self.pid}"
        self.directory.mkdir(mode=0o700)
        self.actions, self.screenshots = [], {}
        self.source, self.reviewed, self.saved = None, None, False
        self._assert_live()
        self._record("bound_owned_gui", window=str(self.window))

    def _assert_live(self):
        require(self.session.window_pids.get(self.instance) == self.pid, "Aether GUI instance changed")
        require(self.session.command("xdotool", "getwindowpid", str(self.window)).stdout.strip() == str(self.pid),
                "Aether window changed owner")
        require(Path(f"/proc/{self.pid}/exe").samefile(self.session.binaries["aether"]),
                "actual Aether executable differs from the isolated copy")
        require(f"XDG_RUNTIME_DIR={self.root}".encode() in Path(f"/proc/{self.pid}/environ").read_bytes().split(b"\0"),
                "Aether process escaped its private runtime")

    def _record(self, action, **fields):
        row = {"action": action, "pid": self.pid, "monotonic_ns": time.monotonic_ns(), **fields}
        self.actions.append(row)
        self._write()
        return row

    def _write(self):
        path = self.directory / "ui-actions.json"
        path.write_text(json.dumps({"schema": 1, "app": self.app, "instance": self.instance,
                                   "pid": self.pid, "window": str(self.window), "actions": self.actions,
                                   "screenshots": self.screenshots,
                                   "claim": "real DOM and element input; persistence verdict belongs to relay"},
                                  indent=2, ensure_ascii=False) + "\n")
        path.chmod(0o600)

    def evidence(self):
        path = self.directory / "ui-actions.json"
        return {"path": str(path), "sha256": digest(path), "pid": self.pid, "screenshots": dict(self.screenshots)}

    def screenshot(self, name):
        require(re.fullmatch(r"[a-z0-9-]+", name) is not None, "invalid screenshot name")
        path = self.directory / f"{name}.png"
        self.session.command("import", "-window", str(self.window), str(path), timeout=20)
        self.screenshots[name] = {"path": str(path), "sha256": digest(path)}
        self._write()
        return self.screenshots[name]

    def _read(self, selector, attribute="textContent"):
        require(attribute in {"textContent", "value", "disabled", "open"}, "unsupported DOM observation")
        return self.driver.execute("return document.querySelector(arguments[0])?.[arguments[1]]", [selector, attribute])

    def _click(self, selector, action):
        self._assert_live()
        self.driver.click(selector, trace_hit=True)
        return self._record(action, selector=selector)

    def _attention_button(self, text):
        def locate():
            result = self.driver.execute("""
                const root = document.querySelector('#eva-attention-items');
                if (!root) return [];
                return Array.from(root.querySelectorAll('article')).flatMap((article, ai) =>
                    Array.from(article.querySelectorAll('button')).flatMap((button, bi) =>
                        button.textContent.trim() === arguments[0] && !button.disabled && button.getClientRects().length ?
                        [{selector: `#eva-attention-items article:nth-of-type(${ai+1}) button:nth-of-type(${bi+1})`,
                          text: button.textContent.trim()}] : []));
            """, [text])
            require(len(result) <= 1, "ambiguous Aether attention button")
            return result[0] if result else None
        return wait_for(f"Aether {text} button", locate)

    def run_failed_command(self, repository, *, profile=None):
        require(self.source is None, "source command already submitted")
        repository = Path(repository).resolve(strict=True)
        profile = Path(profile or self.root / "profile").resolve(strict=True)
        require(repository.is_relative_to(self.root) and profile.is_relative_to(self.root),
                "Aether source repository or profile escaped the private session")
        before = {fact_key(row) for row in read_index(profile / "dialogue-index.json")["results"]}
        receipt = self.directory / "source-command.json"
        script = self.root / "bin" / f"eva-draft-source-{self.pid}"
        script.write_text("""#!/usr/bin/python3
import json, os
from pathlib import Path
pid, parent = os.getpid(), os.getppid()
Path(""" + repr(str(receipt)) + """).write_text(json.dumps(dict(pid=pid,parent=parent,
    parent_executable=os.readlink(f'/proc/{parent}/exe'),pgid=os.getpgrp(),tty=os.ttyname(0),
    foreground_pgid=os.tcgetpgrp(0),cwd=os.getcwd(),intended_exit_code=7)))
print('EVA_DRAFT_CREATION_REAL_SHELL_FAILURE', flush=True)
raise SystemExit(7)
""")
        script.chmod(0o700)
        started_at_ms = time.time_ns() // 1_000_000
        command = f"cd {shlex.quote(str(repository))} && {shlex.quote(str(script))}"
        self._assert_live()
        self.driver.type("#ime-input", command + "\ue007")
        self._record("source_command_typed", command=command, script_sha256=digest(script))
        wait_for("real Aether foreground command receipt", lambda: receipt.is_file() and receipt.stat().st_size)
        recorded = json.loads(receipt.read_text())
        require(recorded["pgid"] == recorded["foreground_pgid"]
                and recorded["tty"].startswith("/dev/pts/") and recorded["cwd"] == str(repository)
                and Path(recorded["parent_executable"]).samefile(self.session.binaries["jsh"])
                and recorded["intended_exit_code"] == 7,
                "Aether command did not execute in its private integrated jsh foreground")
        wait_for("source command exit", lambda: not Path(f"/proc/{recorded['pid']}").exists())
        self.source = {"profile": profile, "before": before, "started_at_ms": started_at_ms,
                       "receipt": recorded, "repository": str(repository)}
        self.screenshot("real-shell-failure")
        return self._record("source_failure_executed", receipt=recorded,
                            receipt_path=str(receipt), receipt_sha256=digest(receipt))

    def wait_failed_fact(self, profile=None):
        require(self.source is not None, "run the real source command first")
        profile = Path(profile or self.source["profile"]).resolve(strict=True)
        require(profile == self.source["profile"], "source fact profile changed")
        captured = {}
        def observed():
            document = read_index(profile / "dialogue-index.json")
            fact = fresh_failed_fact(document, self.source["before"], self.source["started_at_ms"])
            if fact:
                captured.update(document=document, fact=fact)
            return fact
        fact = wait_for("real coordinator Aether failed command fact", observed)
        snapshot = self.directory / "observed-dialogue-index.json"
        snapshot.write_text(json.dumps(captured["document"], indent=2, ensure_ascii=False) + "\n")
        self._record("failed_fact_observed", fact=fact, index_snapshot=str(snapshot), sha256=digest(snapshot))
        return fact

    def open_work_card(self):
        self._click("#eva-open", "work_card_open_clicked")
        wait_for("Aether work card admission", lambda: self._read("#eva-status") == "Ask Eva")
        self.screenshot("eva-work-card")

    def send_message(self, text):
        require(isinstance(text, str) and text.strip() and "\n" not in text and len(text) <= 4096,
                "creation dialogue requires one bounded text line")
        self.driver.clear("#eva-message")
        self.driver.type("#eva-message", text)
        require(self._read("#eva-message", "value") == text, "Aether question text changed")
        self.screenshot("eva-question-before-send")
        return self._click("#eva-send", "eva_question_sent")

    def approve(self):
        if not self._read("#eva-attention", "open"):
            self._click("#eva-attention > summary", "attention_opened")
        button = self._attention_button("Apply suggestion")
        self.screenshot("eva-proposal-before-approval")
        return self._click(button["selector"], "eva_proposal_approve_clicked")

    def review_draft(self, handoff, repository):
        require(isinstance(handoff, dict) and isinstance(handoff.get("operation_id"), str)
                and isinstance(handoff.get("title"), str) and isinstance(handoff.get("goal"), str),
                "review requires the relay's real handoff")
        repository = Path(repository).resolve(strict=True)
        require(repository.is_relative_to(self.root), "draft repository escaped private session")
        button = self._attention_button("Open task composer")
        self._click(button["selector"], "open_task_composer_clicked")
        wait_for("exact Aether Eva draft fields", lambda: (
            self._read("#native-title", "value") == handoff["title"]
            and self._read("#native-goal", "value") == handoff["goal"]))
        require(self._read("#native-start", "disabled") is True,
                "Aether Start became available before saving the reviewed draft")
        self.driver.clear("#native-repository")
        self.driver.type("#native-repository", str(repository))
        require(self._read("#native-repository", "value") == str(repository), "Aether repository field changed")
        wait_for("Aether Save enabled", lambda: self._read("#native-save-draft", "disabled") is False)
        self.reviewed = handoff["operation_id"]
        self.screenshot("eva-draft-before-save")
        return self._record("exact_handoff_draft_reviewed", operation_id=self.reviewed,
                            title=handoff["title"], goal=handoff["goal"], repository=str(repository))

    def draft_visible(self):
        self._assert_live()
        state = self.driver.execute("""
            const save = document.querySelector('#native-save-draft');
            const goal = document.querySelector('#native-goal');
            const discard = document.querySelector('#native-discard-eva');
            return {ready: !!save && !!goal && !!discard,
                eva_draft: discard ? !discard.hidden : null,
                save_disabled: save ? save.disabled : null};
        """)
        require(isinstance(state, dict) and state.get("ready") is True
                and type(state.get("eva_draft")) is bool,
                "Aether native composer DOM is unavailable; cannot establish draft absence")
        # controls() projects evaDraft directly into discard.hidden. Save may
        # be disabled while the same draft is busy; that is not draft absence.
        visible = state["eva_draft"]
        self._record("draft_visibility_observed", visible=visible, dom=state)
        return visible

    def save(self):
        require(self.reviewed and not self.saved, "review one actual Eva draft before saving it once")
        self.saved = True
        row = self._click("#native-save-draft", "create_task_clicked")
        return {**row, "operation_id": self.reviewed, "persistence_confirmed": False}
