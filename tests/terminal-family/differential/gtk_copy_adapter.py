#!/usr/bin/env python3
"""Execute verbatim production GTK copy functions without loading GTK.

Input/output are JSONL. Each input has id, core_revision, frame and selection;
frame contains cols, rows (cells with text and width 0/1/2), row_wrapped,
wrap_copy_ends and margin_gaps. Selection is zero-based, end-exclusive.

The source functions come from one immutable Git revision. Their identities
and the bridge source hash accompany every observation. The adapter projects
engine cells into scalar display offsets, then executes the actual
logical_selection and push_painted_character functions. It does not construct
a GTK TextBuffer, dispatch a shortcut, validate focus, or read a clipboard.
This scope is gtk-copy-function, never native-frontend acceptance.

Wide-continuation endpoints, rectangular selection, malformed frames, mixed
source revisions and unrecognized source shapes are blocked explicitly.
Exit 0 means observations were produced, not that an oracle comparison passed.
"""

import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[3]
SOURCE_PATH = "crates/jterm_gtk_view/src/view.rs"
TEMPLATE = Path(__file__).with_name("gtk_copy_template.rs")


class Blocked(ValueError):
    pass


def digest(value):
    return hashlib.sha256(value.encode() if isinstance(value, str) else value).hexdigest()


def git(core, *arguments):
    result = subprocess.run(["git", "-C", str(core), *arguments], text=True,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30)
    if result.returncode:
        raise Blocked(result.stderr.strip() or "Git source lookup failed")
    return result.stdout


def braced_item(source, prefix):
    """Extract one Rust item verbatim, ignoring braces in strings/comments."""
    starts = [match.start() for match in re.finditer(re.escape(prefix), source)]
    if len(starts) != 1:
        raise Blocked(f"expected exactly one source item {prefix!r}, found {len(starts)}")
    start = starts[0]
    opening = source.find("{", start + len(prefix))
    if opening < 0:
        raise Blocked("source item has no opening brace")
    level = 0
    index = opening
    while index < len(source):
        if source.startswith("//", index):
            newline = source.find("\n", index)
            if newline < 0:
                break
            index = newline + 1
            continue
        if source.startswith("/*", index):
            depth = 1
            index += 2
            while index < len(source) and depth:
                if source.startswith("/*", index):
                    depth += 1
                    index += 2
                elif source.startswith("*/", index):
                    depth -= 1
                    index += 2
                else:
                    index += 1
            continue
        if source[index] in ("\"", "'"):
            quote = source[index]
            # Function bodies in the admitted items have char literals but no
            # Rust labels/lifetimes; their signatures precede the opening brace.
            index += 1
            while index < len(source):
                if source[index] == "\\":
                    index += 2
                elif source[index] == quote:
                    index += 1
                    break
                else:
                    index += 1
            continue
        if source[index] == "{":
            level += 1
        elif source[index] == "}":
            level -= 1
            if level == 0:
                return source[start:index + 1]
        index += 1
    raise Blocked("unbalanced or unrecognized Rust source item")



# The bridge below mirrors only the live linear-copy entry's boundary and
# colored-erase rules. Admit a reviewed selected_text shape, not just a name.
REVIEWED_LIVE_SELECTION_SHA256 = frozenset({
    "a12a44495db2cdd6552ae57aee7d75f73b76fbe13f2177af3e47a677e7016bb0",
    # a7abb0a: the colored-erase and_then closure is wrapped in braces;
    # its expression and all other selected_text code are unchanged.
    "d0729d01163d3efcc9c47e4cfc2bcca598016fb1c78d55220e252bd796d63354",
})


def row_projection_source(source):
    features = ("\n    fn copy_suffix_start(self)", "\n    fn linear_colored_erase_end(self)",
                "let starts_at_alternate_boundary =")
    present = [feature in source for feature in features]
    if not any(present):
        return None
    reviewed = {
        "\nfn selected_text(": REVIEWED_LIVE_SELECTION_SHA256,
        "\n    fn character_offset(": {"47254151a571f3f2e432112348d17f2bc722c2d940748139c75c47e3c66054fe"},
        "\n    fn character_range(": {"747921f96c1d0f4ba99c295393d5a759bbb81c2ee032f1067ddd53f6c64dd08b"},
    }
    if not all(present) or any(digest(braced_item(source, marker)) not in expected
                               for marker, expected in reviewed.items()):
        raise Blocked("unreviewed live GTK selection projection")
    row = braced_item(source, "\npub(crate) enum RowSource<'a> ")
    methods = [braced_item(source, marker) for marker in (
        "\n    pub(crate) fn row(", "\n    fn has_image(",
        "\n    pub(crate) fn synthetic_copy_suffix_start(", "\n    fn copy_suffix_start(",
        "\n    fn linear_colored_erase_end(", "\n    fn underline_colors(", "\n    pub(crate) fn clusters(",
    )]
    return ("\nuse jterm_engine::{frame::{CellFrame,Row}, terminal::HistoryPage, UnderlineColorRun};\n"
            "#[derive(Clone, Copy)]" + row + "\nimpl<'a> RowSource<'a> {\n"
            + "\n".join(methods) + "\n}\n")


def hosted_projection(source, template):
    projection = row_projection_source(source)
    if projection is None:
        return template, None
    marker = '    output.push_str("],\\\"margin_gaps\\\":[");'
    if template.count(marker) != 1:
        raise Blocked("hosted probe projection marker changed")
    emitted = """    output.push_str("],\\\"gtk_copy_suffix_ends\\\":[");
    for index in 0..frame.rows().len() {
        if index > 0 { output.push(','); }
        match RowSource::Live(&frame, index, 0).copy_suffix_start() {
            Some(value) => write!(output, "{value}").unwrap(),
            None => output.push_str("null"),
        }
    }
    output.push_str("],\\\"gtk_linear_colored_erase_ends\\\":[");
    for index in 0..frame.rows().len() {
        if index > 0 { output.push(','); }
        match RowSource::Live(&frame, index, 0).linear_colored_erase_end() {
            Some(value) => write!(output, "{value}").unwrap(),
            None => output.push_str("null"),
        }
    }
"""
    return template.replace(marker, emitted + marker) + projection, digest(projection)


def production_source(core, revision):
    exact = git(core, "rev-parse", "--verify", revision + "^{commit}").strip()
    if not re.fullmatch(r"[0-9a-f]{40}", exact):
        raise Blocked("source revision did not resolve to one Git commit")
    source = git(core, "show", f"{exact}:{SOURCE_PATH}")
    projection = row_projection_source(source)
    row = braced_item(source, "\nstruct CopyRow ")
    fields = re.findall(r"^    (\w+): ([^\n]+),$", row, re.M)
    known = [("wrapped", "bool"), ("margin_gap", "Option<usize>")]
    suffix = fields == known + [("suffix_start", "Option<usize>")]
    if fields != known and not suffix:
        raise Blocked("unrecognized production CopyRow fields")
    declaration = "#[derive(Clone, Copy, Default)]" + row
    if source.count("\nimpl CopyRow {"):
        if not suffix:
            raise Blocked("unexpected CopyRow impl without the known suffix field")
        declaration += "\n" + braced_item(source, "\nimpl CopyRow ")
    elif suffix:
        raise Blocked("suffix CopyRow is missing its production impl")
    logical = braced_item(source, "\nfn logical_selection<'a>(")
    signature = (
        "\nfn logical_selection<'a>(\n"
        "    selected: &str,\n    first_row: usize,\n    first_offset: usize,\n"
        "    copy_row: impl Fn(usize) -> (CopyRow, &'a [(usize, char)]),\n"
        ") -> String {"
    )
    if not logical.startswith(signature):
        raise Blocked("production logical_selection signature changed")
    painted = braced_item(source, "\nfn push_painted_character(")
    signature = (
        "\nfn push_painted_character(\n    run: &mut String,\n"
        "    separators: &mut Vec<(usize, char)>,\n    offset: i32,\n"
        "    character: char,\n) {"
    )
    if not painted.startswith(signature):
        raise Blocked("production push_painted_character signature changed")
    template = TEMPLATE.read_text()
    generated = template
    for marker, text in {
        "/* SOURCE_COPY_ROW */": declaration,
        "/* SOURCE_LOGICAL_SELECTION */": logical,
        "/* SOURCE_PUSH_PAINTED_CHARACTER */": painted,
        "/* SOURCE_SUFFIX_INITIALIZER */": "suffix_start: _suffix_start," if suffix else "",
    }.items():
        if generated.count(marker) != 1:
            raise Blocked("bridge template marker is not unique: " + marker)
        generated = generated.replace(marker, text)
    return generated, {
        "core_revision": exact, "view_path": SOURCE_PATH,
        "view_blob": git(core, "rev-parse", f"{exact}:{SOURCE_PATH}").strip(),
        "view_sha256": digest(source), "copy_row_sha256": digest(declaration),
        "logical_selection_sha256": digest(logical),
        "push_painted_character_sha256": digest(painted),
        "template_sha256": digest(template), "bridge_source_sha256": digest(generated),
        "supports_synthetic_suffix": suffix,
        "gtk_projection_source_sha256": digest(projection) if projection is not None else None,
        "live_selection_sha256": (digest(braced_item(source, "\nfn selected_text("))
                                  if projection is not None else None),
        "verbatim_functions": ["logical_selection", "push_painted_character"],
        "projection_scope": "engine cells projected by the test bridge; GTK presentation not executed",
    }


@contextmanager
def build_adapter(core, revision, rustc=None):
    source, receipt = production_source(core, revision)
    compiler = rustc or shutil.which("rustc")
    if not compiler:
        candidate = Path("/home/agent/.cargo/bin/rustc")
        compiler = str(candidate) if candidate.is_file() else None
    if not compiler:
        raise Blocked("rustc is unavailable; production GTK copy function was not executed")
    compiler_version = subprocess.run([str(compiler), "--version"], text=True,
                                      stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=15)
    if compiler_version.returncode:
        raise Blocked("rustc cannot run: " + compiler_version.stderr.strip())
    receipt["compiler"] = compiler_version.stdout.strip()
    with tempfile.TemporaryDirectory(prefix="gtk-copy-function-") as directory:
        directory = Path(directory)
        path = directory / "bridge.rs"
        path.write_text(source)
        binary = directory / "gtk-copy-function"
        compiled = subprocess.run(
            [str(compiler), "--edition=2021", "-O", str(path), "-o", str(binary)],
            text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=90,
        )
        if compiled.returncode:
            raise Blocked("verbatim GTK copy bridge did not compile: " + compiled.stderr[-6000:])
        receipt["bridge_binary_sha256"] = digest(binary.read_bytes())
        yield binary, receipt


def integer(value):
    return type(value) is int and value >= 0


def encode_case(case, revision):
    if not isinstance(case, dict):
        raise Blocked("input must be an object")
    producer = case.get("core_revision")
    if producer != revision:
        raise Blocked("frame core_revision must match the GTK source revision exactly")
    frame = case.get("frame")
    selection = case.get("selection")
    if not isinstance(frame, dict) or not isinstance(selection, dict):
        raise Blocked("frame and selection objects are required")
    if selection.get("rectangular", False):
        raise Blocked("rectangular selection is not implemented by this adapter")
    columns = frame.get("cols")
    rows = frame.get("rows")
    if not integer(columns) or not 1 <= columns <= 256 or not isinstance(rows, list) or not 1 <= len(rows) <= 128:
        raise Blocked("frame dimensions exceed the supported GTK grid (1..128 rows, 1..256 columns)")
    for name in ("row_wrapped", "wrap_copy_ends", "margin_gaps"):
        if not isinstance(frame.get(name), list) or len(frame[name]) != len(rows):
            raise Blocked("frame requires one " + name + " entry per row")
    for endpoint in ("start", "end"):
        point = selection.get(endpoint)
        if not isinstance(point, list) or len(point) != 2 or not all(map(integer, point)):
            raise Blocked(endpoint + " must be a nonnegative [row,column] endpoint")
        r, c = point
        if not (r < len(rows) and c <= columns or r == len(rows) and c == 0):
            raise Blocked(endpoint + " is outside the frame")
    start, end = selection["start"], selection["end"]
    encoded = ["\t".join(map(str, [*start, *end, columns, len(rows)]))]
    for index, row in enumerate(rows):
        if not isinstance(row, list) or len(row) != columns:
            raise Blocked("each frame row must contain exactly cols physical cells")
        wrapped = frame["row_wrapped"][index]
        margin = frame["margin_gaps"][index]
        suffix = frame["wrap_copy_ends"][index]
        if type(wrapped) is not bool:
            raise Blocked("row_wrapped must contain booleans")
        for name, value in (("margin_gaps", margin), ("wrap_copy_ends", suffix)):
            if value is not None and (not integer(value) or value > columns
                                      or name == "margin_gaps" and value == columns):
                raise Blocked("invalid " + name + " physical column")
        fields = [str(int(wrapped)), "-" if margin is None else str(margin),
                  "-" if suffix is None else str(suffix)]
        for column, cell in enumerate(row):
            if not isinstance(cell, dict) or type(cell.get("width")) is not int or cell["width"] not in (0, 1, 2):
                raise Blocked("cell needs width 0, 1 or 2")
            width, text = cell["width"], cell.get("text")
            if not isinstance(text, str) or (width and not text):
                raise Blocked("lead cell needs its complete nonempty cluster text")
            if any(character in text for character in ("\r", "\n", "\0")):
                raise Blocked("physical cell contains a control character outside this projection")
            if width == 0 and (column == 0 or row[column - 1].get("width") != 2):
                raise Blocked("orphan wide continuation")
            if width == 2 and (column + 1 == columns or not isinstance(row[column + 1], dict)
                               or row[column + 1].get("width") != 0):
                raise Blocked("wide lead does not have a continuation")
            if width == 0 and ([index, column] in (start, end) or margin == column):
                raise Blocked("wide-continuation selection endpoint or margin is unsupported")
            fields.append(str(width) + ":" + text.encode("utf-8").hex())
        encoded.append("\t".join(fields))
    return "\n".join(encoded) + "\n"



def project_case(case, receipt):
    """Apply reviewed live selection metadata to the bridge's scalar offsets.

    The engine emits production RowSource observations; the raw engine suffix
    remains separate, as it certifies the alternate-boundary rule.
    """
    expected = receipt.get("gtk_projection_source_sha256")
    frame = case["frame"]
    fields = ("gtk_copy_suffix_ends", "gtk_linear_colored_erase_ends")
    present = any(field in frame for field in fields) or case.get("gtk_projection_source_sha256") is not None
    if not expected:
        if present:
            raise Blocked("projection supplied for an unsupported GTK source")
        return case, False
    if not present and case.get("frame_scope") == "synthetic adapter unit-test input":
        return case, False
    if case.get("gtk_projection_source_sha256") != expected:
        raise Blocked("live GTK row projection provenance is missing or mismatched")
    rows, cols = frame["rows"], frame["cols"]
    if frame.get("screen") not in ("primary", "alternate"):
        raise Blocked("live GTK projection requires screen identity")
    for field in fields:
        values = frame.get(field)
        if (not isinstance(values, list) or len(values) != len(rows)
                or any(value is not None and (not integer(value) or value > cols) for value in values)):
            raise Blocked("invalid " + field)

    def scalar_offset(row, column):
        offset = 0
        for index, cell in enumerate(rows[row]):
            if index == column:
                return offset if cell["width"] else offset - len(rows[row][index - 1]["text"])
            if cell["width"]:
                offset += len(cell["text"])
        return offset

    start, end = sorted((case["selection"]["start"], case["selection"]["end"]))
    first_row, first_col = start
    last_row = min(end[0], len(rows) - 1)
    projected = list(frame[fields[0]])
    for index, cutoff in enumerate(frame[fields[1]]):
        if cutoff is None or index >= last_row:
            continue
        if index == first_row and scalar_offset(index, first_col) >= scalar_offset(index, cutoff):
            continue
        previous = projected[index]
        if previous is None or scalar_offset(index, cutoff) < scalar_offset(index, previous):
            projected[index] = cutoff
    leading = False
    if start != end and first_row < len(rows) and first_col < cols and frame["screen"] == "alternate":
        synthetic = frame["wrap_copy_ends"][first_row]
        suffix = frame[fields[0]][first_row]
        leading = (rows[first_row][first_col]["text"].startswith(" ")
                   and frame["row_wrapped"][first_row]
                   and synthetic is not None and suffix is not None
                   and scalar_offset(first_row, synthetic) == scalar_offset(first_row, first_col)
                   and scalar_offset(first_row, suffix) == scalar_offset(first_row, first_col))
    return {**case, "frame": {**frame, "wrap_copy_ends": projected}}, leading


def run_case(binary, receipt, case):
    result = {
        "id": case.get("id") if isinstance(case, dict) else None,
        "scope": "gtk-copy-function", "status": "blocked", "executed": False,
        "oracle_compared": False, "source": receipt,
        "frame_core_revision": case.get("core_revision") if isinstance(case, dict) else None,
        "frame_source_sha256": case.get("engine_source_sha256") if isinstance(case, dict) else None,
        "frame_scope": case.get("frame_scope") if isinstance(case, dict) else None,
    }
    try:
        # Validate the original frame before reading supplemental metadata.
        encode_case(case, receipt["core_revision"])
        projected, leading = project_case(case, receipt)
        payload = encode_case(projected, receipt["core_revision"])
        observation = subprocess.run([str(binary)], input=payload, text=True,
                                     stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=10)
        if observation.returncode:
            raise Blocked("production function bridge rejected the input: " + observation.stderr[-3000:])
        output = observation.stdout.strip()
        if not re.fullmatch(r"(?:[0-9a-f]{2})*", output):
            raise Blocked("copy bridge returned a malformed hex result")
        if leading:
            output = "20" + output
        copied = bytes.fromhex(output).decode("utf-8")
        result.update(status="observed", executed=True, text=copied, text_hex=output, copy_hex=output,
                      selection=case["selection"], frame_input_sha256=digest(payload),
                      gtk_boundary_prefix=leading,
                      projection_input_sha256=digest(json.dumps(case, sort_keys=True, ensure_ascii=False)))
    except (Blocked, OSError, UnicodeError, subprocess.SubprocessError) as error:
        result["reason"] = str(error)
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core", type=Path, default=ROOT)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--input", default="-", help="input JSONL file or - for stdin")
    parser.add_argument("--output", default="-", help="output JSONL file or - for stdout")
    parser.add_argument("--receipt", type=Path, help="optional source/compile receipt JSON")
    parser.add_argument("--rustc", help="path to a Rust compiler")
    args = parser.parse_args(argv)
    content = sys.stdin.read() if args.input == "-" else Path(args.input).read_text()
    cases = []
    try:
        for line in content.splitlines():
            if line.strip():
                cases.append(json.loads(line))
        if not cases:
            raise Blocked("no frame records were supplied")
        with build_adapter(args.core.resolve(), args.revision, args.rustc) as (binary, receipt):
            results = [run_case(binary, receipt, case) for case in cases]
            if args.receipt:
                args.receipt.parent.mkdir(parents=True, exist_ok=True)
                args.receipt.write_text(json.dumps(receipt, ensure_ascii=False, indent=2) + "\n")
    except (Blocked, OSError, ValueError, subprocess.SubprocessError) as error:
        results = [{"id": case.get("id") if isinstance(case, dict) else None,
                    "scope": "gtk-copy-function", "status": "blocked", "executed": False,
                    "oracle_compared": False, "reason": str(error)}
                   for case in cases or [None]]
    output = "".join(json.dumps(result, ensure_ascii=False) + "\n" for result in results)
    if args.output == "-":
        sys.stdout.write(output)
    else:
        path = Path(args.output)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(output)
    return 0 if all(result["status"] == "observed" for result in results) else 2


if __name__ == "__main__":
    sys.exit(main())
