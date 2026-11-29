#!/usr/bin/env python3
"""Compare a Hosted engine with real xterm and GNOME VTE on a disposable X display."""

import argparse
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import unicodedata

from reference_probe import CPR, SUITES, cases

ROOT = Path(__file__).resolve().parent


def run_suite(name, directory, engine, xterm):
    directory.mkdir()
    fixture = cases(name)
    env = dict(os.environ, LC_ALL="C.UTF-8", GDK_BACKEND="x11")
    capture = directory / "xterm.print"
    child = [
        sys.executable,
        str(ROOT / "reference_probe.py"),
        str(directory / "xterm.json"),
        "--suite",
        name,
    ]
    resources = []
    if name == "modes":
        capture.touch()
        for setting in (
            "*printAttributes:0",
            "*printerExtent:true",
            "*printerFormFeed:true",
            "*printerCommand:cat >> " + shlex.quote(str(capture)),
        ):
            resources += ["-xrm", setting]
        child += ["--xterm-print", str(capture)]
    subprocess.run(
        [
            xterm,
            "-geometry",
            "40x10",
            "-fa",
            "Monospace",
            "-fs",
            "12",
            "-u8",
            "-xrm",
            "*titeInhibit:false",
            *resources,
            "-e",
            *child,
        ],
        env=env,
        check=True,
        timeout=100,
    )
    subprocess.run(
        [
            sys.executable,
            str(ROOT / "vte_reference.py"),
            str(directory / "vte.json"),
            "--suite",
            name,
        ],
        env=env,
        check=True,
        timeout=90,
    )
    xt, vt = [
        json.loads((directory / f).read_bytes()) for f in ("xterm.json", "vte.json")
    ]
    if xt["size"] != [40, 10] or vt["size"] != xt["size"]:
        raise ValueError("reference geometry differs from fixture")
    pages = capture.read_bytes().split(b"\x0c") if capture.exists() else None
    if pages is not None and (len(pages) != len(fixture) + 1 or pages[-1]):
        raise ValueError("incomplete xterm screen export")
    wire = "".join(f"{case['id']} {case['write'].encode().hex()}\n" for case in fixture)
    records = subprocess.check_output(
        [engine], input=wire, text=True, timeout=30
    ).splitlines()
    rows = []
    for idx, (case, x, v, line) in enumerate(
        zip(fixture, xt["steps"], vt["steps"], records, strict=True)
    ):
        key, reply, frame, unsupported = line.split()
        if key != case["id"] or x["name"] != key or v["name"] != key:
            raise ValueError("out-of-order reference data")
        cpr = CPR.fullmatch(bytes.fromhex(reply))
        if not cpr:
            raise ValueError(f"invalid engine CPR for {key}")
        pos = list(map(int, cpr.groups()))
        vte_expected = case.get("libvte_cpr", case["cpr"])
        passed = (
            x["cpr"] == pos == case["cpr"]
            and v["cpr"] == vte_expected
            and int(unsupported) == 0
        )
        result = dict(
            case=key,
            xterm=x["cpr"],
            libvte=v["cpr"],
            engine=pos,
            expected=case["cpr"],
            libvte_expected=vte_expected,
            unsupported=int(unsupported),
        )
        if pages is not None:
            texts = [pages[idx].decode(), v["text"], bytes.fromhex(frame).decode()]
            expected = case["visible"] + "\n" * 10
            passed &= all(unicodedata.normalize("NFC", s) == expected for s in texts)
            result.update(raw_equal=len(set(texts)) == 1, text=texts)
        rows.append(dict(result, passed=passed))
    return dict(libvte=vt["libvte"], scope="reference-and-hosted-engine", rows=rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="new evidence directory")
    parser.add_argument("--engine", required=True, type=Path)
    parser.add_argument("--xterm", default="xterm")
    args = parser.parse_args()
    executable = shutil.which(args.xterm)
    if not executable:
        parser.error("xterm executable missing")
    out = args.output.resolve()
    out.mkdir(exist_ok=False)
    results = {
        name: run_suite(name, out / name, args.engine.resolve(), executable)
        for name in SUITES
    }
    report = dict(
        xterm=subprocess.check_output([executable, "-version"], text=True).strip(),
        suites=results,
    )
    (out / "comparison.json").write_text(
        json.dumps(report, ensure_ascii=False, indent=2) + "\n"
    )
    failed = [r["case"] for s in results.values() for r in s["rows"] if not r["passed"]]
    if failed:
        raise SystemExit("failed checkpoints: " + ", ".join(failed))
    print(
        f"{sum(len(s['rows']) for s in results.values())} native reference checkpoints passed"
    )


if __name__ == "__main__":
    main()
