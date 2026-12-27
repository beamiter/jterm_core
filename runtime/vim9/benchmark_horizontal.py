#!/usr/bin/env python3
"""Time horizontal motion through long lines with a real Vim 9 PTY.

Each four-column move must publish the expected source bytes in all four
rows, even when the visible text repeats. Wall time includes Vim's render
timer, channel delivery and JSON decoding. The host does no GUI painting.
"""

import argparse
import json
from pathlib import Path
import subprocess
import tempfile
import time

from benchmark_metrics import check_horizontal_frame, distribution
from benchmark_render import process_cpu_seconds
import test_bridge
from test_bridge import Editor, VIM


ROWS = 4
PATTERNS = ("abcd", "a界e\u0301", "界汉")


def measure(pattern, offset, samples):
    with tempfile.TemporaryDirectory(prefix="vim9-horizontal-") as directory:
        root = Path(directory)
        editor = Editor(root, authenticate=False)
        try:
            editor.send({"action": "auth", "token": editor.token, "protocol": 1,
                         "render_protocol": 9})
            editor.wait(lambda message: message.get("event") == "state")
            source = root / "long.txt"
            source.write_text((pattern * (offset // 4 + 60) + "\n") * ROWS, encoding="utf-8")
            editor.request("open", path=str(source))
            editor.ex("set nowrap nonumber norelativenumber nocursorline sidescrolloff=0")
            editor.ex(f"normal! {offset + 1}|zs")
            frame = editor.gui_frame()
            check_horizontal_frame(frame, pattern, offset, ROWS)
            leftcol = offset
            durations = []
            cpu_before = process_cpu_seconds(editor.process.pid)
            for index in range(samples):
                previous = frame
                right = index % 4 < 2
                leftcol += 4 if right else -4
                start = time.perf_counter()
                editor.keys("4zl" if right else "4zh")
                frame = editor.wait(lambda message:
                    message.get("event") in ("render", "render_delta")
                    and message["revision"] > previous["revision"])
                durations.append((time.perf_counter() - start) * 1000)
                check_horizontal_frame(frame, pattern, leftcol, ROWS, previous)
            cpu_after = process_cpu_seconds(editor.process.pid)
            return {
                "pattern": pattern, "offset_columns": offset, "source_rows": ROWS,
                "key_to_semantic_frame": distribution(durations),
                "vim_cpu_ms_per_move": round((cpu_after - cpu_before) * 1000 / samples, 3)
                if cpu_before is not None and cpu_after is not None else None,
            }
        finally:
            editor.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runtime", type=Path)
    parser.add_argument("--samples", type=int, default=64)
    parser.add_argument("--offset", type=int, default=2400)
    args = parser.parse_args()
    if not VIM:
        parser.error("Install Vim 9 or set VIM9_TEST_VIM")
    if args.samples < 1 or not 0 <= args.offset <= 3840 or args.offset % 4:
        parser.error("Use positive samples and a multiple of four columns in 0..3840")
    if args.runtime:
        if not args.runtime.is_file():
            parser.error("--runtime must name an existing bridge.vim")
        test_bridge.RUNTIME = args.runtime.resolve()
    print(json.dumps({
        "metric": "PTY input to semantic frame with UTF-8 byte and row checks",
        "transport": "render_protocol 9",
        "runtime": str(test_bridge.RUNTIME),
        "vim": subprocess.check_output([VIM, "--version"], text=True).splitlines()[0],
        "percentile_method": "nearest-rank: ceil(0.95 * samples)",
        "results": [measure(pattern, args.offset, args.samples) for pattern in PATTERNS],
    }, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
