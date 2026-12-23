# Codex CLI on eight Linux terminals

Run one terminal at a time in a private Xvfb display. The driver uses XTest
key presses and releases, a native PTY witness, a real Codex CLI process
and a loopback-only Responses fixture. Each case sends **one Return** and
keeps every POST in the raw record. There is no automatic retry. No model
account, API key or access to a remote provider is required.

## Three independent modes

| Mode | Inter-key target | Pause after last XFlush | Codex option |
|---|---|---|---|
| standard | 5 ms, then a second case at 0 ms | 1,800 ms for each | default |
| immediate | 0 ms | none | default |
| fast | 0 ms | none | `-c disable_paste_burst=true` |

Every mode opens a separate window and uses a fresh HOME, XDG profile,
CODEX_HOME and working directory. The two immediate modes type exactly
the same 128 ASCII characters as the second standard case. Zero means no
intentional delay. The recorded gap is measured from the actual final key
flush on the sender. An application can queue input after that point.
The fast override is confined to that CLI process. It changes Codex's
handling of rapid input and can affect multiline paste.

## Run

Use Linux with readable process PSS, Python 3.11+, Bash, Xvfb with XTEST,
xauth, xdotool, dbus-run-session, libX11, libXtst, DejaVu Sans Mono and Mesa
software OpenGL and Vulkan drivers. Install the runtime libraries for
each selected terminal, including WebKitGTK for Aether. The reference
native CLI is 0.179.0. Use an idle machine and stop compilation.
From this directory, replace the executable paths and run a small check.

```bash
python3 -m venv .venv
source .venv/bin/activate
python3 -m pip install -r requirements.txt
python3 -B -m unittest -v test_protocol.py
export CODEX_BIN=/path/to/native/codex
export ANVIL_BIN=/path/to/anvil
export BENCH_WORKDIR="$(mktemp -d -p "$HOME" cli.XXXXXXXX)"
bash run.sh --out sample --count 5 xterm anvil
python3 report.py sample
```

Use a short, writable path that allows execution outside a project and the
system temporary directory. Supply a new output directory for each run.
Binaries default to PATH lookup. Other optional overrides are FORGE_BIN,
EMBER_BIN, FROST_BIN, AETHER_BIN, XTERM_BIN, ALACRITTY_BIN and
XFCE4_TERMINAL_BIN. BENCH_SOURCE_ROOT may name the parent of the application
source trees for Cargo.toml package versions.

Omit application names to run all eight. The default mode is standard.
Use `--modes immediate,fast` for only the immediate pair or `--rapid` for the
full matrix. The latter runs 72 windows with these settings.

```bash
bash run.sh --out repeat --rounds 3 --count 20 --rapid
python3 report.py repeat
```

**Run the report even if the measurement exits with status 1.** The driver
continues to the next window after a timeout, mismatch, duplicate or setup
error. Both commands return 1 if any window failed. The verifier also
rejects missing or reordered windows, extra Return events, changed driver
files, inconsistent payloads, truncated watch periods or changed application
hashes. It works offline with the Python standard library.

## Optional pause sweep

To observe how a pause before the only Return changes delivery, run each
selected delay in a fresh default-CLI session. The text and inter-key
cadence match the immediate case.

```bash
bash run.sh --out sweep --pauses-ms 0,100,250,550,1000,1800 --rounds 3 xterm anvil
python3 report.py sweep
```

Compare exact, attempted and planned counts in `pauses.csv`. An observed
successful delay is specific to the sampled load, build and input sequence.
There is no guaranteed minimum safe interval. This diagnostic does not
change the CLI or resend a key.

## Read the data

- `meta.json` describes the machine, CLI, driver hashes and protocol.
  `raw.jsonl` records every window, executable hash, actual CLI arguments,
  monotonic timestamps, observed user request text, PSS and individual key
  timings. Screenshots of failures are in `logs/`. Use `--snapshot` to also
  record successful windows after measurement.
- `summary.csv` covers standard runs. `immediate.csv` separates default and
  fast modes. `attempts.csv` lists every planned case including unattempted
  cases. An incomplete standard case ends its window so leftover input
  cannot contaminate the next payload.
- Each case observes from the first key injection through an 8-second
  request deadline after Return. After a first POST the driver watches
  for 1 more second to detect duplicates. It compares the final user
  message to the expected text and requires exactly one input text part.
  A POST during typing, a mismatch, multiple requests, a late request or
  a timeout fails the case. Startup and title requests before typing are
  retained separately from measured input. Requests beyond the observation
  window cannot be ruled out.
- The standard window measures key-to-PTY and key-to-pixel timings before
  Codex starts. The PTY witness reads one byte and changes a color patch.
  The controller receives a local acknowledgment and samples the center
  pixel with XGetImage. Startup includes the Python witness. CLI latency
  ends when the local server finishes reading a request. The terminal PSS
  snapshot includes descendants except the Codex subtree.
- Timing and memory columns use medians and nearest-rank p95. Submission
  times cover exact deliveries only. A missing metric stays blank.
  Three rounds give three independent windows per mode per app, so the
  p95 of a small group is typically the largest sample. Software rendering,
  build profiles, effective grids and the local fixture limit conclusions
  about hardware, release builds and remote model latency.

See the [Chinese protocol](README.zh-CN.md) for additional detail.
