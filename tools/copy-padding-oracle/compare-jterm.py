#!/usr/bin/env python3
"""Compare exact GTK copy functions against fresh xterm PRIMARY receipts."""
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

root = Path.cwd()
sys.path.insert(0, str(root / "tests/terminal-family/differential"))
from gtk_copy_adapter import build_adapter, run_case
from run import observed_hosted, compare

revision, output = sys.argv[1:]
assert re.fullmatch(r"[0-9a-f]{40}", revision)
out = Path(output)
source_root = out.parent / "copy-padding-private-engine"
archive = subprocess.check_output(["git", "archive", revision, "crates/jterm_engine"])
source_root.mkdir()
subprocess.run(["tar", "-xf", "-", "-C", str(source_root)], input=archive, check=True)
engine = source_root / "crates/jterm_engine"
example = engine / "examples/family_copy_probe.rs"
assert not example.exists()
example.parent.mkdir(exist_ok=True)
probe = (root / "tests/terminal-family/differential/hosted_probe.rs").read_text()
before = r'write!(output, "{{\"text\":{},\"width\":{width}}}", quoted(text)).unwrap();'
after = r'''write!(output, "{{\"text\":{},\"width\":{width},\"written_space\":{}}}",
                   quoted(text), cell.is_written_space()).unwrap();'''
assert probe.count(before) == 1
example.write_text(probe.replace(before, after))
probe_sha256 = hashlib.sha256(example.read_bytes()).hexdigest()
lock = engine / "Cargo.lock"
locked = lock.read_bytes()
target = source_root / "target"
subprocess.run(["cargo", "rustc", "--locked", "--manifest-path", str(engine / "Cargo.toml"),
                "--target-dir", str(target), "--example", "family_copy_probe",
                "--", "--cfg", "copy_suffix"], check=True)
assert lock.read_bytes() == locked
sources = {str(p.relative_to(engine)): hashlib.sha256(p.read_bytes()).hexdigest()
           for p in sorted((engine / "src").rglob("*.rs"))}
source_sha = hashlib.sha256(json.dumps(sources, sort_keys=True).encode()).hexdigest()
build = {"binary": target / "debug/examples/family_copy_probe", "revision": revision,
         "source_sha256": source_sha}
corpus_file = root / "tools/copy-padding-oracle/corpus.json"
corpus = json.loads(corpus_file.read_bytes())
expected = json.loads((out / "summary.json").read_bytes())
assert expected["fragmentation_equivalent"]
assert expected["corpus_sha256"] == hashlib.sha256(json.dumps(corpus, ensure_ascii=False, sort_keys=True,
                                                        separators=(",", ":")).encode()).hexdigest()
matrix = {}
with build_adapter(root, revision) as (binary, provenance):
    for profile in ("physical", "reflow", "embedded-reflow"):
        modes = {}
        for mode in ("whole", "byte"):
            frames = observed_hosted(build, corpus, profile, mode, out / f"frame-{profile}-{mode}.jsonl")
            results = {}
            for case, frame in zip(corpus["cases"], frames, strict=True):
                name = case["id"]
                oracle = expected["observations"][name]
                got = run_case(binary, provenance, frame)
                assert got["status"] == "observed", got
                assert got["id"] == name and got["selection"] == oracle["selection"]
                got.update(cpr=frame["cpr"], geometry=frame["geometry"])
                comparison = compare(case, dict(oracle, status="observed"), got)
                if name.startswith("hard-") or name in {"erase-el0-hard-break", "selection-hard-newline"}:
                    row = frame["frame"]["rows"][0]
                    start = case["selection"]["start"][1]
                    assert all(cell["width"] == 1 and type(cell["written_space"]) is bool for cell in row)
                    copy_end = max((index + 1 for index, cell in enumerate(row)
                                    if cell["text"] != " " or cell["written_space"]), default=0)
                    modeled = "".join(cell["text"] for cell in row[start:copy_end]).encode()
                    expected_before_newline, sep, _ = bytes.fromhex(oracle["copy_hex"]).partition(b"\n")
                    assert sep
                    comparison["hard_line_cell_observation"] = {
                        "painted_row": "".join(cell["text"] for cell in row),
                        "written_space_columns": [index for index, cell in enumerate(row)
                                                  if cell["written_space"]],
                        "candidate_copy_end": copy_end, "projected_prefix_hex": modeled.hex(),
                        "xterm_prefix_hex": expected_before_newline.hex(),
                        "metadata_distinguishes": modeled == expected_before_newline,
                    }
                results[name] = comparison
            modes[mode] = results
        assert modes["whole"] == modes["byte"], (profile, modes)
        matrix[profile] = modes
report = {"scope": "isolated Hosted engine and verbatim copy function; no native GTK clipboard",
          "commit": revision, "engine_source_manifest_sha256": source_sha, "probe_sha256": probe_sha256,
          "lock_sha256": hashlib.sha256(locked).hexdigest(), "adapter": provenance,
          "results": matrix}
(out / "jterm-gtk-copy-comparison.json").write_text(json.dumps(report, indent=2) + "\n")
for profile, modes in matrix.items():
    print(profile, json.dumps({name: data for name, data in modes["whole"].items()
                             if data["status"] != "pass"}))
