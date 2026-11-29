"""Run fullscreen programs in the ordinary shell of a mapped GTK terminal."""
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile


def exercise_fullscreen_apps(root, command, type_text, key, screen_text, copy_word, wait):
    programs = {name: shutil.which(name) for name in ("vim", "nvim", "tmux", "less", "htop")}
    missing = [name for name, path in programs.items() if not path]
    if missing:
        raise RuntimeError("Missing fullscreen fixture programs: " + ", ".join(missing))

    files = root / "fullscreen-fixtures"
    files.mkdir()
    command("cd " + shlex.quote(str(files)))
    document = "GuiEditorWitness 中 e\u0301\nsecond line\n"
    pager = "GuiPagerCopyWitness"
    last = "GuiPagerLastLine"
    inline_first, inline_last = "GuiInlineCopyWitness", "GuiInlineLastLine"
    nested_first, nested_last = "GuiNestedCopyWitness", "GuiNestedLastLine"
    for filename, first, end in (("pages", pager, last), ("inline", inline_first, inline_last),
                                 ("nested", nested_first, nested_last)):
        (files / filename).write_text(first + "\n" + "page filler\n" * 256 + end + "\n", encoding="utf-8")
    sentinel = "GuiPrimaryWitness"
    done = "GuiProgramFinished"
    shell = files / "run-app"
    shell.write_text(
        "#!/bin/sh\n"
        "export LANG=C.UTF-8 LC_ALL=C.UTF-8 LESSHISTFILE=-\n"
        "unset LESS VIMINIT EXINIT TMUX TMUX_PANE\n"
        "printf '\\033[2J\\033[H%s\\n' " + sentinel + "\n"
        'name=$1; shift\n"$@"\nrc=$?\n'
        'printf "%s\\n" "$rc" > "$name.status"\n'
        f'printf "\\n{done} %s %s\\n" "$name" "$rc"\n',
        encoding="utf-8",
    )

    def shown(marker):
        return wait(marker, lambda: marker in screen_text())

    def launch(name, argv):
        command("sh run-app " + shlex.join([name, *map(str, argv)]))

    def finish(name, restored=True):
        receipt = files / (name + ".status")
        wait(name + " exit status", lambda: receipt.exists() and receipt.read_text().strip())
        assert receipt.read_text().strip() == "0", (name, receipt.read_text())
        shown(f"{done} {name} 0")
        if restored:
            assert sentinel in screen_text(), (name, "primary screen missing")

    def on_alternate(marker):
        def isolated():
            current = screen_text()
            return marker in current and sentinel not in current
        wait(f"{marker} on the isolated application screen", isolated)

    for name in ("vim", "nvim"):
        path = files / (name + "-document")
        path.write_text(document, encoding="utf-8")
        flags = ["-Nu", "NONE", "-n", "-i", "NONE"] if name == "vim" else ["--clean", "-n", "-i", "NONE"]
        # VimResized is emitted by the application after its PTY receives SIGWINCH.
        width_file = name + ".widths"
        record = f"call writefile([string(&columns)], '{width_file}', 'a')"
        launch(name, [programs[name], *flags, "-c", "autocmd VimResized * " + record, "-c", record, path.name])
        on_alternate("GuiEditorWitness")

        def widths():
            receipt = files / width_file
            return [int(line) for line in receipt.read_text().splitlines() if line] if receipt.exists() else []

        initial = wait(name + " initial columns", lambda: widths() and widths()[0])
        key("ctrl+shift+e")
        wait(name + " received narrower geometry", lambda: any(w < initial for w in widths()))
        wait("new split owns the keyboard", lambda: (text := screen_text()).strip() and "GuiEditorWitness" not in text)
        command("exit")
        wait(name + " received restored geometry", lambda: len(widths()) >= 3 and widths()[-1] == initial)
        on_alternate("GuiEditorWitness")
        type_text("gg0iVerified")
        key("Escape")
        command(":wq")
        finish(name)
        assert path.read_bytes() == ("Verified" + document).encode(), name

    launch("pager", [programs["less"], "pages"])
    on_alternate(pager)
    key("shift+Page_Up")
    on_alternate(pager)
    copy_word(pager)
    type_text("G")
    on_alternate(last)
    type_text("q")
    finish("pager")
    assert last not in screen_text(), "less left its last page on the primary screen"

    launch("pager-x", [programs["less"], "-X", "inline"])
    shown(inline_first)
    type_text("G")
    shown(inline_last)
    type_text("q")
    finish("pager-x", restored=False)
    assert inline_last in screen_text(), "less -X discarded the page it painted on primary"

    launch("monitor", [programs["htop"], "-d", "10"])
    on_alternate("Setup")
    key("F2")
    shown("Meters")
    key("Escape")
    on_alternate("Setup")
    type_text("q")
    finish("monitor")

    # Two real servers use distinct, short socket paths. The pager is inside
    # both clients; administrative commands only inspect it.
    with tempfile.TemporaryDirectory(prefix="jterm-mux-", dir="/tmp") as sockets:
        def client(name):
            return [programs["tmux"], "-S", str(Path(sockets) / name), "-f", "/dev/null"]

        outer, inner = client("outer"), client("inner")
        nested_pager = [programs["less"], "nested"]
        inner_command = shlex.join(["env", "-u", "TMUX", "-u", "TMUX_PANE", *inner,
                                    "new-session", "-s", "inside", shlex.join(nested_pager)])
        try:
            launch("mux", [*outer, "new-session", "-s", "outside", inner_command])
            on_alternate(nested_first)
            key("ctrl+b")
            type_text("d")
            finish("mux")
            for endpoint, session in ((outer, "outside"), (inner, "inside")):
                subprocess.run([*endpoint, "has-session", "-t", session], check=True, timeout=5)
            capture = subprocess.check_output([*inner, "capture-pane", "-p", "-t", "inside"], timeout=5)
            assert nested_first.encode() in capture
            launch("reattach", [*outer, "attach-session", "-t", "outside"])
            on_alternate(nested_first)
            type_text("G")
            on_alternate(nested_last)
            type_text("q")
            finish("reattach")
        finally:
            for endpoint in (inner, outer):
                subprocess.run([*endpoint, "kill-server"], check=False, timeout=5,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    command("cd - >/dev/null")
    print("GTK fullscreen apps passed: Vim/Neovim resize and saves, less clipboard and -X, "
          "htop setup, nested tmux detach and reattach", flush=True)
