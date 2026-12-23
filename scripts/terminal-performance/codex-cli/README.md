# Local Codex CLI observations on X11

This standalone Linux development probe runs real terminal windows one at a
time on a private Xvfb display. It starts a PTY witness, then runs the native
Codex CLI against a loopback-only Responses fixture. Every trial has a fresh
home, XDG profile and Codex configuration. No login or model credits are needed.

Use Python 3.11 or later, Bash, Xvfb with XTEST, xauth, xdotool, dbus-run-session,
libX11, libXtst, Mesa software OpenGL and Vulkan drivers, DejaVu Sans Mono,
readable process PSS and the runtime libraries for each selected terminal.
The reference CLI is 0.179.0. From this directory, replace the executable
paths and run on an idle machine with compilation stopped.

```bash
python3 -m venv .venv
source .venv/bin/activate
python3 -m pip install -r requirements.txt
export CODEX_BIN=/path/to/native/codex
export ANVIL_BIN=/path/to/anvil
export BENCH_WORKDIR="$(mktemp -d -p "$HOME" cli.XXXXXXXX)"
bash run.sh --out sample --count 5 xterm anvil
python3 report.py sample
```

The working directory must allow execution. Use a short absolute path outside
the project tree and system temporary directory. Each output directory must
be new. The remaining optional overrides are FORGE_BIN, EMBER_BIN, FROST_BIN,
AETHER_BIN, XTERM_BIN, XFCE4_TERMINAL_BIN and ALACRITTY_BIN. Programs default
to PATH lookup. BENCH_SOURCE_ROOT can point to the parent of the application
source directories to read package versions. Omit the application names to
run all eight.

```bash
bash run.sh --out repeat --rounds 3 --count 20 --rapid
python3 report.py repeat
```

The report validates the script hashes and raw records before writing
`summary.csv`. Startup includes the Python witness. XTest-to-PTY and
XTest-to-pixel timings use a changing color patch **before Codex starts**.
The pixel endpoint is XGetImage readback. The Codex measurements end when
the local HTTP server receives the request body. Two 128-character bursts
per trial use a 1.8-second pause before Return and exact text comparison.
The optional `--rapid` observation follows both bursts, cycles through 0,
100 and 550 ms pauses and records a second Return separately in `rapid.csv`.
Three rounds give just one observation per pause per terminal.

Preserve failed trials and inspect `raw.jsonl` and `meta.json` for versions,
effective grids, timings, input and process memory. Development builds, desktop
chrome, software rendering and a local model fixture limit comparisons.
These observations do not establish release performance, physical display
latency or remote model response time. See the [detailed protocol in Chinese](README.zh-CN.md).
