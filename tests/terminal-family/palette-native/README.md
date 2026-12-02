# Native palette readiness

`run.py` sends the normal palette shortcut, types `>ask eva`, verifies the
visible matching action and closes with Escape in an isolated Xvfb desktop.
It checks the running GUI PID and executable against its exact Cargo receipt,
records warmups and individual samples, and captures the first and last
measured palette windows.

The default observer keeps one AT-SPI connection in the private session. It
finds the owned visible palette dialog, reads its focused editable control,
and requires exactly one visible matching action after typing. Children and states use fresh bus
queries. The observer reports its scan timestamps and traversed-node count.
Closing and reopening every cycle verifies that a previous dialog cannot
supply the next observation. `--observer subprocess` retains the original
short-lived probe for comparison.

Run with a Python environment containing Pillow and tomllib. The private
AT-SPI observer additionally uses the system Python's PyGObject and Atspi.

```sh
python -B tests/terminal-family/palette-native/run.py \
  --repo /path/to/frozen/forge \
  --binary /path/to/exact/forge \
  --build-receipt /path/to/cargo-build.jsonl \
  --coordinator-source /path/to/jcompanion \
  --daemon /path/to/jcompaniond \
  --wm /path/to/jwm \
  --output /path/to/fresh/results \
  --samples 30 --warmups 3
```

The report measures elapsed monotonic time from keyboard dispatch to the
accessibility observation of readiness. Keyboard subprocess, observer scans,
transport and polling are included. The report records observer costs
separately. Each run saves source and binary identities, raw probe responses,
configuration, screenshots and RSS samples. These observations cover semantic
interaction readiness in private Xvfb. Frame presentation, input-to-photon
latency and physical hardware performance require their corresponding gates.
