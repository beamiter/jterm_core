"""Run unchanged expected bytes through the current GTK widget in private Sway."""
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import time

from keyboard_protocol import CASES, save, witness

CHOSEN = CASES


def run(binary, client, evidence):
    assert os.environ.get("GITHUB_ACTIONS") == "true"
    assert not os.environ.get("DISPLAY") and not os.environ.get("WAYLAND_DISPLAY")
    assert len(CHOSEN) == 21 and len({c["id"] for c in CHOSEN}) == 21
    assert CHOSEN[0]["id"] == "legacy" and CHOSEN[-1]["id"] == "ris-restores-legacy"
    env = dict(os.environ, WLR_BACKENDS="headless", WLR_RENDERER="pixman",
               WLR_LIBINPUT_NO_DEVICES="1", GDK_BACKEND="wayland", GDK_DEBUG="no-portals")
    runtime = evidence / "xdg"
    runtime.mkdir(mode=0o700)
    env["XDG_RUNTIME_DIR"] = str(runtime)
    config = evidence / "sway.conf"
    config.write_text("xwayland disable\noutput * resolution 1024x768\nseat seat0 fallback true\n")
    with (evidence / "sway.log").open("wb") as swaylog:
        sway = sp.Popen(["sway", "--unsupported-gpu", "-c", str(config)], env=env,
                        stdout=swaylog, stderr=sp.STDOUT)
        app = None
        seat = None
        def wait(action, fn):
            until = time.monotonic() + 12
            while time.monotonic() < until:
                assert sway.poll() is None
                if app is not None:
                    assert app.poll() is None
                if result := fn():
                    return result
                time.sleep(.03)
            raise RuntimeError(action)
        try:
            sock = wait("private Wayland socket", lambda: next((x for x in runtime.glob("wayland-*") if x.is_socket()), None))
            swaysock = wait("private sway IPC", lambda: next((x for x in runtime.glob("sway-ipc*.sock") if x.is_socket()), None))
            env.update(WAYLAND_DISPLAY=sock.name, SWAYSOCK=str(swaysock))
            with (evidence / "seat.log").open("wb") as seatlog:
                seat = sp.Popen(["wtype", "-s", "600000", "-k", "F24"], env=env,
                                stdout=seatlog, stderr=sp.STDOUT)
            def has_keyboard():
                assert seat.poll() is None
                seats = json.loads(sp.check_output(["swaymsg", "-t", "get_seats"], env=env))
                return any(int(s.get("capabilities", 0)) & 2 for s in seats)
            wait("keyboard capability advertised before GTK startup", has_keyboard)
            with (evidence / "widget.log").open("wb") as applog:
                app = sp.Popen([binary, __file__, str(evidence)], env=env, stdout=applog, stderr=sp.STDOUT)
                def focused():
                    tree = json.loads(sp.check_output(["swaymsg", "-t", "get_tree"], env=env))
                    queue = [tree]
                    while queue:
                        node = queue.pop()
                        if node.get("focused") and node.get("name") == "JTerm native Wayland keyboard probe":
                            return True
                        queue.extend(node.get("nodes", []) + node.get("floating_nodes", []))
                    return False
                wait("active Sway toplevel", focused)
                wait("GTK terminal text view has focus", (evidence / "gtk-focus.txt").exists)
                for n, case in enumerate(CHOSEN):
                    def ready():
                        state = evidence / "state.json"
                        if not state.exists():
                            return False
                        s = json.loads(state.read_text())
                        if s.get("status") == "failed":
                            raise RuntimeError(s)
                        return s == {"case": n, "status": "ready"}
                    wait(f"{case['id']} complete mode reply", ready)
                    log_path = evidence / f"{case['id']}-keymap.log"

                    def inject(argv):
                        result = sp.run(argv, env=env, capture_output=True, text=True, timeout=5)
                        with log_path.open("a") as log:
                            log.write(json.dumps(argv) + "\n" + result.stdout + result.stderr)
                        result.check_returncode()

                    for combo in case["keys"]:
                        *mods, symbol = combo.split("+")
                        keys = [x for mod in mods for x in ("-M",mod)]
                        keys += ["-k",symbol]
                        keys += [x for mod in reversed(mods) for x in ("-m",mod)]
                        inject(["wtype", *keys])
                    if held := case.get("hold"):
                        inject(["wtype","-P",held,"-s","900","-p",held])
                    for code, mask in case.get("physical_punctuation", []):
                        inject([client,str(code),mask])
                    if caps := case.get("persistent_caps"):
                        inject([client,caps,"none"])
                    if case.get("physical_shift_a"):
                        inject([client,"30","shift"])
                    save(evidence / "sent.json", {"case": n})
                    path = evidence / f"case-{n:02d}.json"
                    wait(f"actual input for {case['id']}", path.exists)
                    result = json.loads(path.read_text())
                    print(json.dumps(result), flush=True)
                    assert result["status"] == "passed", result
                wait("final exact keyboard receipt", (evidence / "result.json").exists)
        finally:
            if app is not None and app.poll() is None:
                app.terminate()
                app.wait(timeout=5)
            if seat is not None and seat.poll() is None:
                seat.terminate()
                seat.wait(timeout=5)
            sway.terminate()
            sway.wait(timeout=5)


if __name__ == "__main__":
    if len(sys.argv) == 2:
        witness(Path(sys.argv[1]), cases=CHOSEN)
    else:
        run(str(Path(sys.argv[1]).resolve()), str(Path(sys.argv[2]).resolve()),
            Path(sys.argv[3]).resolve())
