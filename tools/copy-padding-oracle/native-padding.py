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
        no_owner = want["transport"] == "no_primary_owner"
        # An absent X11 PRIMARY owner is not a UTF-8 clipboard byte value.
        # Assert no synthetic text leaked in our clipboard, but don't claim
        # equivalent ownership through the separate GTK copy command.
        results[name][mode] = dict(actual_copy_hex=actual, oracle_copy_hex=want["copy_hex"],
                                   oracle_transport=want["transport"],
                                   raw_equal=None if no_owner else actual == want["copy_hex"])
    assert set(results) == set(expected) and len(results) == len(corpus)
    for observations in results.values():
        assert set(observations) == {"whole", "byte"}
        assert observations["whole"] == observations["byte"]
    report = {"scope": "focused mapped GTK/X11 pane.copy with GTK selection and GDK clipboard readback; selection set by the harness, no physical pointer",
              "results": results}
    out.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps({name: item["whole"] for name, item in results.items()}))
    owned = [v["whole"] for v in results.values() if v["whole"]["oracle_transport"] == "primary_utf8"]
    no_owner = [v["whole"] for v in results.values() if v["whole"]["oracle_transport"] == "no_primary_owner"]
    assert len(owned) == 35 and len(no_owner) == 6
    assert all(r["raw_equal"] for r in owned), owned
    assert all(r["actual_copy_hex"] == "" for r in no_owner), no_owner
    print("35 exact native clipboard comparisons; six xterm no-owner cases reported separately.")
