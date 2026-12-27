#!/usr/bin/env python3
"""Time live Vim diagnostic updates against a deterministic local provider."""

import argparse
import json
from pathlib import Path
import statistics
import tempfile
import time

import test_bridge
from benchmark_serialization import cpu_ns
from test_lsp_diagnostic_columns import DiagnosticEditor


def measure(root: Path, label: str, text: str, count: int, samples: int) -> dict:
    utf16 = text.encode("utf-16-le")
    units = len(utf16) // 2
    if label == "prefix":
        positions = list(range(count))
    else:
        positions = list(range(units - 1, units - count - 1, -1))
        positions[-5:] = [0, 1, units, units + 7, units + 11]
    # Decoding a truncated surrogate pair drops its upper half, leaving
    # the byte offset at the start of the corresponding code point.
    expected = {p: 1 + len(utf16[:2 * p].decode("utf-16-le", "ignore").encode("utf-8"))
                for p in positions}
    editor = DiagnosticEditor(root)
    elapsed, cpu = [], []
    try:
        if editor.publish(text, positions) != expected:
            raise RuntimeError(f"Incorrect initial byte offsets for {label}")
        for key, move in (("Q", "j"), ("W", "k")):
            editor.ex(f"nnoremap {key} <Cmd>call reverse(g:column_test_diagnostics) "
                      f"<Bar> doautocmd User LspDiagsUpdated <Bar> normal! {move}<CR>")
        for index in range(samples):
            editor.messages.clear()
            start = time.perf_counter_ns()
            before = cpu_ns(editor.process.pid)
            editor.keys("Q" if index % 2 == 0 else "W")
            state = editor.state_where(lambda s: s["line"] == 2 - index % 2, timeout=12)
            after = cpu_ns(editor.process.pid)
            elapsed.append((time.perf_counter_ns() - start) / 1e6)
            if before is not None and after is not None:
                cpu.append((after - before) / 1e6)
            positions.reverse()
            actual = editor.columns(state)
            if actual != expected or list(actual) != positions or len(state["diagnostics"]) != count:
                raise RuntimeError(f"Incorrect or stale diagnostics for {label} at update {index + 1}")
    finally:
        editor.close()
    return {"fixture": label, "bytes": len(text.encode("utf-8")), "diagnostics": count,
            "median_ms": statistics.median(elapsed),
            "median_vim_cpu_ms": statistics.median(cpu) if len(cpu) == samples else None}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--samples", type=int, default=5)
    parser.add_argument("--runtime", type=Path, help="Override the bridge.vim used for each update")
    args = parser.parse_args()
    if not test_bridge.VIM or args.samples < 1:
        parser.error("Use a positive sample count and install Vim 9 or set VIM9_TEST_VIM")
    if args.runtime:
        if not args.runtime.is_file():
            parser.error("--runtime must name an existing bridge.vim file")
        test_bridge.RUNTIME = args.runtime.resolve()
    results = []
    for label, text, count in (("short", "a中😀é" * 6, 16), ("mixed", "a中😀é" * 800, 96),
                               ("ASCII", "xyz " * 1200, 96), ("combining", "é界" * 1500, 96),
                               ("emoji", "😀" * 3000, 96), ("prefix", "中😀é" * 16000, 32)):
        with tempfile.TemporaryDirectory(prefix="vim9-lsp-") as directory:
            results.append(measure(Path(directory), label, text, count, args.samples))
    print(json.dumps({"runtime": str(test_bridge.RUNTIME), "samples": args.samples,
                      "results": results}, indent=2))


if __name__ == "__main__":
    main()
