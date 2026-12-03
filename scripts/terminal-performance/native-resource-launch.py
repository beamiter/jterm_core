"""Launch Ember or Frost directly with the public resource witness in its PTY."""

import json
import math
import re
import shlex
from pathlib import Path


def prepare_winit(args, environment, witness):
    """Prepare a fresh product config and its executable foreground PTY fixture."""
    if args.app not in ("ember", "frost"):
        raise ValueError("the native startup adapter requires Ember or Frost")
    if not witness or any(not isinstance(argument, str) or not argument or "\0" in argument
                          for argument in witness):
        raise ValueError("the public witness requires nonempty literal arguments")
    font = re.fullmatch(r"(.+?)\s+([0-9]+(?:\.[0-9]+)?)", args.font.strip())
    if font is None:
        raise ValueError("supply a font family followed by its numeric size")
    family, size = font.group(1), float(font.group(2))
    if not math.isfinite(size) or not 8 <= size <= 72:
        raise ValueError("the native font size must be between 8 and 72")

    output = Path(args.output).resolve()
    configuration = Path(environment["XDG_CONFIG_HOME"]) / args.app
    configuration.mkdir(mode=0o700, parents=True, exist_ok=True)
    shell = output / "resource-witness-shell"
    with shell.open("x", encoding="utf-8") as stream:
        stream.write("#!/bin/sh\nexec " + shlex.join(witness) + "\n")
    shell.chmod(0o700)
    values = {
        "shell": str(shell),
        "terminal_mode": "block",
        "restore_session": False,
        "eva_companion_enabled": False,
        "jsh_update_check": "never",
        "ai_enabled": False,
        "initial_width": 1280,
        "initial_height": 900,
        "font_family": family,
        "font_size": size,
    }
    # Both products use the same inherited content/chrome size when these
    # fields are absent. Pin them separately for this fixed-font resource run.
    values["ui_font_size" if args.app == "ember" else "chrome_font_size"] = size
    path = configuration / "config.toml"
    with path.open("x", encoding="utf-8") as stream:
        for key, value in values.items():
            stream.write(f"{key} = {json.dumps(value, ensure_ascii=False)}\n")
    path.chmod(0o600)

    environment["WINIT_UNIX_BACKEND"] = "x11"
    environment.pop("WAYLAND_DISPLAY", None)
    environment.pop("SWAYSOCK", None)
    # Ember's explicit environment override precedes config.shell.
    if args.app == "ember":
        environment["EMBER_SHELL"] = str(shell)
    return [str(Path(args.binary).resolve())]
