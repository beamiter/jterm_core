"""Generate Rust corpus and compare the exact native GTK clipboard receipts."""
import json
from pathlib import Path
import re
import sys

cmd, corpus_path, *args = sys.argv[1:]
corpus = json.loads(Path(corpus_path).read_text())["cases"]
if cmd == "prepare":
    destination, generated = map(Path, args)
    def rust_bytes(text):
        return 'b"' + ''.join(f'\\x{byte:02x}' for byte in text.encode()) + '"'
    definitions = []
    for case in corpus:
        assert re.fullmatch(r"[a-z0-9-]+", case["id"])
        ops = []
        for operation in case["operations"]:
            if "resize" in operation:
                rows, cols = operation["resize"]
                ops.append(f"Op::Resize({rows}, {cols})")
            else:
                ops.append("Op::Write(" + rust_bytes(operation["write"]) + ")")
        start, end = tuple(case["selection"]["start"]), tuple(case["selection"]["end"])
        definitions.append(
            f'Case {{ id: "{case["id"]}", rows: {case["rows"]}, cols: {case["cols"]}, '
            f'ops: &[{", ".join(ops)}], start: {start}, end: {end} }}')
    generated.write_text("&[\n" + ",\n".join(definitions) + "\n]\n")
    probe = Path(__file__).with_name("native-padding-probe.rs")
    with destination.open("a") as stream:
        stream.write("\n" + probe.read_text())
else:
    assert cmd == "compare"
    log, oracle, out = map(Path, args)
    expected = json.loads(oracle.read_text())["observations"]
    results = {}
    for line in log.read_text().splitlines():
        prefix = "JTERM_PADDING_NATIVE\t"
        if prefix not in line:
            continue
        name, mode, rows, cols, cpr_hex, actual = line.split(prefix, 1)[1].split("\t")
        assert name in expected and mode in {"whole", "byte"}
        want = expected[name]
        assert mode not in results.setdefault(name, {})
        cpr = re.fullmatch(rb"\x1b\[(\d+);(\d+)R", bytes.fromhex(cpr_hex))
        assert cpr and list(map(int, cpr.groups())) == want["cpr"]
        assert dict(rows=int(rows), cols=int(cols)) == want["geometry"]
        bytes.fromhex(actual).decode("utf-8")
        results[name][mode] = dict(actual_copy_hex=actual, oracle_copy_hex=want["copy_hex"],
                                   raw_equal=actual == want["copy_hex"])
    assert set(results) == set(expected) and len(results) == len(corpus)
    for observations in results.values():
        assert set(observations) == {"whole", "byte"}
        assert observations["whole"] == observations["byte"]
    report = {"scope": "focused mapped GTK/X11 pane.copy with GTK selection and GDK clipboard readback; selection set by the harness, no physical pointer",
              "results": results}
    out.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps({name: item["whole"] for name, item in results.items()}))
    # This targeted candidate should fix one reproducer only. No blanket
    # acceptance of mismatches or silent changes to alternate-buffer policy.
    remaining = {"selection-suffix-only": ("58", "2058"),
                 "suffix-only-current-row": ("", "20"),
                 "suffix-ends-at-next-row-zero": ("", "20")}
    observed = {name: (item["whole"]["actual_copy_hex"], item["whole"]["oracle_copy_hex"])
                for name, item in results.items() if not item["whole"]["raw_equal"]}
    assert observed == remaining, (observed, remaining)
    print("Native colored-erase case and nine old passing cases match xterm; three frozen alternate cases unchanged.")
