#!/usr/bin/env python3
"""Capture exact selection bytes from a fresh xterm398 for every corpus case.

Run on a disposable X display, for example ``xvfb-run -a python3
xterm_oracle.py corpus.json /tmp/xterm-receipts``.  This uses the existing
terminal-family/reference_probe CPR fence, real X11 mouse selection and direct
PRIMARY UTF8_STRING readback. It never derives expected text from the engine
under test and never trims or Unicode-normalizes the returned bytes. The historical scratch
``*/oracle.json`` files named by engine regression comments are not in Git;
these files are independently recaptured receipts, not copies of those files.

Coordinates are zero based, row first, with an exclusive selection end.  The
window is explicitly configured for character selection, untrimmed selection,
UTF-8, and zero scrollback.  xterm398 resizes physical rows: it has no primary
reflow option.  A product reflow policy therefore needs its own invariant gate.

``capture(corpus, output_dir, xterm="xterm", fragmentation="whole")`` accepts
a corpus dictionary or path and returns the written ``oracle.json`` object.
The caller must provide DISPLAY for an isolated display.  Each case keeps its
input, actual result and process diagnostics, including failures.
"""

from __future__ import annotations

import argparse
import base64
import ctypes as ct
from ctypes.util import find_library
import hashlib
import json
import os
from pathlib import Path
import re
import select
import shutil
import subprocess
import sys
import termios
import time
import tty


HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE.parent / "alternate"))
from reference_probe import query_position  # noqa: E402


CHAR_SIZE = re.compile(rb"\x1b\[6;(\d+);(\d+)t")
WINDOW_SIZE = re.compile(rb"\x1b\[8;(\d+);(\d+)t")
BORDER = 2


def _json(path, value):
    Path(path).write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n")


def _read_reply(fd, request, pattern, timeout=4.0):
    os.write(fd, request)
    output = bytearray()
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        remaining = max(0, deadline - time.monotonic())
        if not select.select([fd], [], [], remaining)[0]:
            break
        part = os.read(fd, 65536)
        if not part:
            break
        output.extend(part)
        match = pattern.search(output)
        if match:
            return match, bytes(output)
    raise RuntimeError(f"missing reply to {request!r}; partial={bytes(output)!r}")


class XWindowAttributes(ct.Structure):
    _fields_ = [
        (name, ct.c_int) for name in ("x", "y", "width", "height", "border_width", "depth")
    ] + [
        ("visual", ct.c_void_p), ("root", ct.c_ulong), ("window_class", ct.c_int),
        ("bit_gravity", ct.c_int), ("win_gravity", ct.c_int), ("backing_store", ct.c_int),
        ("backing_planes", ct.c_ulong), ("backing_pixel", ct.c_ulong),
        ("save_under", ct.c_int), ("colormap", ct.c_ulong), ("map_installed", ct.c_int),
        ("map_state", ct.c_int), ("all_event_masks", ct.c_long),
        ("your_event_mask", ct.c_long), ("do_not_propagate_mask", ct.c_long),
        ("override_redirect", ct.c_int), ("screen", ct.c_void_p),
    ]


class XSelectionEvent(ct.Structure):
    _fields_ = [
        ("type", ct.c_int), ("serial", ct.c_ulong), ("send_event", ct.c_int),
        ("display", ct.c_void_p), ("requestor", ct.c_ulong), ("selection", ct.c_ulong),
        ("target", ct.c_ulong), ("property", ct.c_ulong), ("time", ct.c_ulong),
    ]


class XEvent(ct.Union):
    _fields_ = [("selection", XSelectionEvent), ("pad", ct.c_long * 24)]


def _selection_bytes(status, actual_type, expected_type, actual_format, remaining, data):
    """Accept only a complete UTF8_STRING property; no conversion or trimming."""
    if status != 0 or actual_type != expected_type or actual_format != 8 or remaining:
        raise RuntimeError(
            f"invalid selection property: status={status}, type={actual_type}, "
            f"expected={expected_type}, format={actual_format}, remaining={remaining}"
        )
    if len(data) > 1048576:
        raise RuntimeError("selection property exceeds the 1 MiB capture limit")
    data.decode("utf-8", errors="strict")
    return data


class MouseSelection:
    """Small Xlib/XTest binding; no dependency on xdotool or Python Xlib."""

    def __init__(self, window):
        self.x = ct.CDLL(find_library("X11"))
        self.xt = ct.CDLL(find_library("Xtst"))
        self.x.XOpenDisplay.argtypes = [ct.c_char_p]
        self.x.XOpenDisplay.restype = ct.c_void_p
        self.x.XCloseDisplay.argtypes = [ct.c_void_p]
        self.x.XSync.argtypes = [ct.c_void_p, ct.c_int]
        self.x.XWarpPointer.argtypes = [
            ct.c_void_p, ct.c_ulong, ct.c_ulong, ct.c_int, ct.c_int,
            ct.c_uint, ct.c_uint, ct.c_int, ct.c_int,
        ]
        self.x.XInternAtom.argtypes = [ct.c_void_p, ct.c_char_p, ct.c_int]
        self.x.XInternAtom.restype = ct.c_ulong
        self.x.XGetSelectionOwner.argtypes = [ct.c_void_p, ct.c_ulong]
        self.x.XGetSelectionOwner.restype = ct.c_ulong
        self.x.XGetWindowAttributes.argtypes = [ct.c_void_p, ct.c_ulong, ct.POINTER(XWindowAttributes)]
        self.x.XQueryTree.argtypes = [ct.c_void_p, ct.c_ulong, ct.POINTER(ct.c_ulong),
                                    ct.POINTER(ct.c_ulong), ct.POINTER(ct.POINTER(ct.c_ulong)),
                                    ct.POINTER(ct.c_uint)]
        self.x.XFree.argtypes = [ct.c_void_p]
        self.x.XCreateSimpleWindow.argtypes = [ct.c_void_p, ct.c_ulong, ct.c_int, ct.c_int,
                                             ct.c_uint, ct.c_uint, ct.c_uint, ct.c_ulong, ct.c_ulong]
        self.x.XCreateSimpleWindow.restype = ct.c_ulong
        self.x.XDestroyWindow.argtypes = [ct.c_void_p, ct.c_ulong]
        self.x.XConvertSelection.argtypes = [ct.c_void_p, ct.c_ulong, ct.c_ulong,
                                            ct.c_ulong, ct.c_ulong, ct.c_ulong]
        self.x.XCheckTypedWindowEvent.argtypes = [ct.c_void_p, ct.c_ulong, ct.c_int, ct.POINTER(XEvent)]
        self.x.XGetWindowProperty.argtypes = [
            ct.c_void_p, ct.c_ulong, ct.c_ulong, ct.c_long, ct.c_long, ct.c_int, ct.c_ulong,
            ct.POINTER(ct.c_ulong), ct.POINTER(ct.c_int), ct.POINTER(ct.c_ulong),
            ct.POINTER(ct.c_ulong), ct.POINTER(ct.POINTER(ct.c_ubyte)),
        ]
        self.xt.XTestFakeButtonEvent.argtypes = [ct.c_void_p, ct.c_uint, ct.c_int, ct.c_ulong]
        self.display = self.x.XOpenDisplay(None)
        if not self.display:
            raise RuntimeError("cannot open the disposable X display")
        self.window = int(window)
        self.primary = self.x.XInternAtom(self.display, b"PRIMARY", False)
        self.trace = {"window": self.window, "transport": "PRIMARY UTF8_STRING"}

    def prepare(self, rows, cols, cell):
        # PTY resize acknowledgement does not establish that the X window is
        # viewable at the same dimensions. Wait for the actual server state.
        deadline = time.monotonic() + 4
        while True:
            attributes = XWindowAttributes()
            if not self.x.XGetWindowAttributes(self.display, self.window, ct.byref(attributes)):
                raise RuntimeError("cannot read xterm window attributes")
            self.trace["window_geometry"] = {"width": attributes.width, "height": attributes.height,
                                             "map_state": attributes.map_state}
            if (attributes.map_state == 2 and attributes.width == cols * cell[1] + 2 * BORDER
                    and attributes.height == rows * cell[0] + 2 * BORDER):
                break
            if time.monotonic() >= deadline:
                raise RuntimeError("xterm window did not become viewable at the requested geometry")
            time.sleep(0.005)
        descendants, pending = set(), [self.window]
        while pending:
            window = pending.pop()
            if window in descendants:
                continue
            descendants.add(window)
            root, parent = ct.c_ulong(), ct.c_ulong()
            children, count = ct.POINTER(ct.c_ulong)(), ct.c_uint()
            if not self.x.XQueryTree(self.display, window, ct.byref(root), ct.byref(parent),
                                     ct.byref(children), ct.byref(count)):
                raise RuntimeError("cannot read xterm window tree")
            try:
                pending.extend(children[index] for index in range(count.value))
            finally:
                if children:
                    self.x.XFree(children)
        self.windows = descendants
        self.trace["window_tree"] = sorted(descendants)

    def close(self):
        if self.display:
            self.x.XCloseDisplay(self.display)
            self.display = None

    def move(self, point, cell):
        row, column = point
        height, width = cell
        # Left-of-centre points give exact column endpoints; xterm's
        # PointToCELL itself handles wide-cell snapping.
        self.x.XWarpPointer(
            self.display, 0, self.window, 0, 0, 0, 0,
            BORDER + column * width + min(1, width - 1),
            BORDER + row * height + height // 2,
        )
        self.x.XSync(self.display, False)
        self.trace.setdefault("mouse_points", []).append({"cell": list(point), "pixel": [
            BORDER + column * width + min(1, width - 1), BORDER + row * height + height // 2,
        ]})

    def _wait_owner(self):
        deadline = time.monotonic() + 4
        self.trace["owner_transitions"] = []
        while True:
            owner = self.x.XGetSelectionOwner(self.display, self.primary)
            transitions = self.trace["owner_transitions"]
            if not transitions or transitions[-1] != owner:
                transitions.append(owner)
            if owner in self.windows:
                self.trace["selection_owner"] = owner
                return owner
            if time.monotonic() >= deadline:
                raise RuntimeError("PRIMARY owner is not a window of the current xterm")
            time.sleep(0.005)

    def select(self, start, end, cell):
        self.move(start, cell)
        if not self.xt.XTestFakeButtonEvent(self.display, 1, True, 0):
            raise RuntimeError("XTest rejected button press")
        self.x.XSync(self.display, False)
        self.move(end, cell)
        if not self.xt.XTestFakeButtonEvent(self.display, 1, False, 0):
            raise RuntimeError("XTest rejected button release")
        self.x.XSync(self.display, False)
        self._wait_owner()

    def read_selection(self):
        # Read the selection through its native X11 protocol. OSC52 uses a
        # separate PTY/paste path, which returned no bytes for two observations
        # in CI run 46357186187 even after three unchanged read-only queries.
        # This makes one conversion request, never reselects or replays a case.
        target = self.x.XInternAtom(self.display, b"UTF8_STRING", False)
        property_atom = self.x.XInternAtom(self.display, b"JTERM_DIFFERENTIAL_PRIMARY", False)
        requestor = self.x.XCreateSimpleWindow(self.display, self.window, 0, 0, 1, 1, 0, 0, 0)
        if not requestor:
            raise RuntimeError("cannot create selection requestor")
        try:
            self.x.XConvertSelection(self.display, self.primary, target, property_atom, requestor, 0)
            self.x.XSync(self.display, False)
            deadline, event = time.monotonic() + 4, XEvent()
            while not self.x.XCheckTypedWindowEvent(self.display, requestor, 31, ct.byref(event)):
                if time.monotonic() >= deadline:
                    raise RuntimeError("missing PRIMARY SelectionNotify")
                time.sleep(0.005)
            notify = event.selection
            self.trace["selection_notify"] = {key: int(getattr(notify, key))
                for key in ("requestor", "selection", "target", "property", "time")}
            if (notify.requestor != requestor or notify.selection != self.primary or
                    notify.target != target or notify.property != property_atom):
                raise RuntimeError("PRIMARY conversion was rejected or returned an unrelated notification")
            actual_type, actual_format = ct.c_ulong(), ct.c_int()
            size, remaining, data = ct.c_ulong(), ct.c_ulong(), ct.POINTER(ct.c_ubyte)()
            status = self.x.XGetWindowProperty(
                self.display, requestor, property_atom, 0, 262144, True, 0,
                ct.byref(actual_type), ct.byref(actual_format), ct.byref(size),
                ct.byref(remaining), ct.byref(data),
            )
            try:
                self.trace["property"] = {"status": status, "type": actual_type.value,
                                           "expected_type": target, "format": actual_format.value,
                                           "length": size.value, "remaining": remaining.value}
                # INCR or a partial/non-byte property cannot be interpreted as
                # UTF-8. Reject before dereferencing its representation.
                _selection_bytes(status, actual_type.value, target,
                                 actual_format.value, remaining.value, b"")
                if size.value > 1048576:
                    raise RuntimeError("selection property exceeds the 1 MiB capture limit")
                if size.value and not data:
                    raise RuntimeError("selection property has length but no data")
                copied = ct.string_at(data, size.value) if data else b""
                self.trace["property"]["raw_hex"] = copied.hex()
                owner = self.x.XGetSelectionOwner(self.display, self.primary)
                self.trace["selection_owner_after_read"] = owner
                if owner != self.trace["selection_owner"]:
                    raise RuntimeError("PRIMARY owner changed during the selection conversion")
                return _selection_bytes(status, actual_type.value, target,
                                        actual_format.value, remaining.value, copied)
            finally:
                if data:
                    self.x.XFree(data)
        finally:
            self.x.XDestroyWindow(self.display, requestor)


def _child(case_path, result_path, fragmentation):
    case = json.loads(Path(case_path).read_bytes())
    result = {
        "id": case["id"], "status": "error", "fragmentation": fragmentation,
        "selection": case["selection"],
    }
    try:
        with open("/dev/tty", "r+b", buffering=0) as terminal:
            fd = terminal.fileno()
            saved = termios.tcgetattr(fd)
            mouse = None
            try:
                tty.setraw(fd)
                cols, rows = os.get_terminal_size(fd)
                if (rows, cols) != (case["rows"], case["cols"]):
                    raise RuntimeError(f"wrong initial geometry: {rows}x{cols}")
                dimensions = []
                for operation in case["operations"]:
                    if set(operation) == {"write"}:
                        payload = operation["write"].encode("utf-8")
                        if fragmentation == "byte":
                            for byte in payload:
                                os.write(fd, bytes([byte]))
                        else:
                            os.write(fd, payload)
                        # Same non-mutating CPR fence as the original oracle.
                        query_position(fd)
                    elif set(operation) == {"resize"}:
                        rows, cols = operation["resize"]
                        os.write(fd, f"\x1b[8;{rows};{cols}t".encode())
                        deadline = time.monotonic() + 4
                        while os.get_terminal_size(fd) != (cols, rows):
                            if time.monotonic() > deadline:
                                raise RuntimeError(f"resize was not acknowledged: {rows}x{cols}")
                            time.sleep(0.005)
                        match, reply = _read_reply(fd, b"\x1b[18t", WINDOW_SIZE)
                        observed = [int(x) for x in match.groups()]
                        if observed != [rows, cols]:
                            raise RuntimeError(f"resize report differs: {observed}")
                        dimensions.append({"rows": rows, "cols": cols, "reply_hex": reply.hex()})
                    else:
                        raise ValueError(f"unsupported operation: {operation!r}")
                cpr = query_position(fd)
                cols, rows = os.get_terminal_size(fd)
                result.update(cpr=cpr, geometry={"rows": rows, "cols": cols}, resize_reports=dimensions,
                              capture_phase="character-size")
                match, char_reply = _read_reply(fd, b"\x1b[16t", CHAR_SIZE)
                cell = [int(x) for x in match.groups()]
                result.update(cell_pixels={"height": cell[0], "width": cell[1]},
                              character_size_reply_hex=char_reply.hex())
                if any(n <= 0 for n in cell):
                    raise RuntimeError(f"invalid character dimensions: {cell}")
                selection = case["selection"]
                if selection.get("mode", "linear") != "linear":
                    raise ValueError("xterm capture currently accepts only linear selections")
                for point in (selection["start"], selection["end"]):
                    if not (len(point) == 2 and 0 <= point[0] < rows and 0 <= point[1] <= cols):
                        raise ValueError(f"selection outside final viewport: {point}, {rows}x{cols}")
                mouse = MouseSelection(os.environ["WINDOWID"])
                result["x11"] = mouse.trace
                result["capture_phase"] = "window-ready"
                mouse.prepare(rows, cols, cell)
                result["capture_phase"] = "mouse-selection"
                mouse.select(selection["start"], selection["end"], cell)
                result["capture_phase"] = "primary-read"
                copied = mouse.read_selection()
                result.update(
                    copy_hex=copied.hex(),
                    copy_base64=base64.b64encode(copied).decode("ascii"),
                    copy_bytes=len(copied), selection_target="UTF8_STRING",
                )
                # Preserve raw bytes and the response even if UTF-8 validation
                # fails. A decoding failure is an error, never replacement text.
                result["copy_utf8"] = copied.decode("utf-8")
                result["capture_phase"] = "complete"
                result["status"] = "observed"
            finally:
                if mouse:
                    mouse.close()
                termios.tcsetattr(fd, termios.TCSANOW, saved)
    except Exception as error:
        result["error"] = f"{type(error).__name__}: {error}"
    _json(result_path, result)
    return 0 if result["status"] == "observed" else 1


def capture(corpus, output_dir, *, xterm="xterm", fragmentation="whole"):
    """Run independent fresh-window observations and retain exact byte receipts."""
    if not isinstance(corpus, dict):
        corpus = json.loads(Path(corpus).read_bytes())
    if fragmentation not in ("whole", "byte"):
        raise ValueError("fragmentation must be whole or byte")
    if not os.environ.get("DISPLAY"):
        raise RuntimeError("DISPLAY missing; run this tool under xvfb-run -a")
    executable = shutil.which(str(xterm))
    if not executable:
        raise RuntimeError(f"xterm executable not found: {xterm}")
    executable = str(Path(executable).resolve())
    version = subprocess.check_output([executable, "-version"], text=True, timeout=10).strip()
    if version != "XTerm(398)":
        raise RuntimeError(f"this oracle requires XTerm(398), observed {version!r}")
    output = Path(output_dir).resolve()
    output.mkdir(parents=True, exist_ok=False)
    records = []
    seen = set()
    for index, case in enumerate(corpus["cases"]):
        if not re.fullmatch(r"[A-Za-z0-9_.-]+", case["id"]) or case["id"] in seen:
            raise ValueError("case IDs must be unique, filesystem-safe identifiers")
        seen.add(case["id"])
        directory = output / f"{index:03d}-{case['id']}"
        directory.mkdir()
        case_path, result_path = directory / "input.json", directory / "result.json"
        _json(case_path, case)
        command = [
            executable, "-geometry", f"{case['cols']}x{case['rows']}+0+0",
            "-bw", "0", "-b", str(BORDER), "-fa", "DejaVu Sans Mono", "-fs", "12", "-u8",
            "-xrm", "*allowWindowOps:true", "-xrm", "*trimSelection:false",
            # Retain the same isolated-window resources as the earlier OSC52
            # receipts. Direct UTF8_STRING capture does not enter its paste filter.
            "-xrm", "*allowPasteControls:true",
            "-xrm", "*selectToClipboard:false", "-xrm", "*titeInhibit:false",
            "-xrm", "*saveLines:0", "-xrm", "*scrollBar:false",
            "-xrm", "*multiClickTime:0",
            "-xrm", "*VT100.translations:#override <Btn1Down>: select-start()\\n<Btn1Motion>: select-extend()\\n<Btn1Up>: select-end(PRIMARY)",
            "-e", sys.executable, str(Path(__file__).resolve()), "--child",
            str(case_path), str(result_path), "--fragmentation", fragmentation,
        ]
        with (directory / "stdout.log").open("wb") as stdout, (directory / "stderr.log").open("wb") as stderr:
            try:
                process = subprocess.run(command, env=dict(os.environ, LC_ALL="C.UTF-8"),
                                         stdout=stdout, stderr=stderr, timeout=30)
                code = process.returncode
            except subprocess.TimeoutExpired:
                code = "timeout"
        if result_path.exists():
            record = json.loads(result_path.read_bytes())
        else:
            record = {"id": case["id"], "status": "error", "fragmentation": fragmentation,
                      "error": "xterm child did not produce a result"}
        record["process_exit"] = code
        if code != 0:
            record["status"] = "error"
        record["receipt_directory"] = directory.name
        records.append(record)
    report = {
        "schema_version": 1,
        "corpus_sha256": hashlib.sha256(
            json.dumps(corpus, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()
        ).hexdigest(),
        "oracle": {
            "name": "xterm", "version": version,
            "binary_sha256": hashlib.sha256(Path(executable).read_bytes()).hexdigest(),
            "resize_policy": "physical",
            "selection_transport": "XTest mouse -> PRIMARY -> XConvertSelection(UTF8_STRING)",
            "selection_transport_revision": 2,
            "font": "DejaVu Sans Mono 12", "trim_selection": False,
            "allow_paste_controls": True,
            "provenance": "fresh native recapture; historical scratch oracle files are not committed",
        },
        "fragmentation": fragmentation,
        "fragmentation_scope": "PTY write granularity; terminal read chunk boundaries are not asserted",
        "records": records,
    }
    _json(output / "oracle.json", report)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("corpus", type=Path, nargs="?")
    parser.add_argument("output", type=Path, nargs="?")
    parser.add_argument("--xterm", default="xterm")
    parser.add_argument("--fragmentation", choices=("whole", "byte"), default="whole")
    parser.add_argument("--self-test", type=Path, metavar="OUTPUT",
                        help="validate coordinates and raw UTF-8 transport using independent literal controls")
    parser.add_argument("--child", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.self_test:
        if args.child or args.corpus or args.output:
            parser.error("--self-test takes only its output directory")
        controls = [
            ("forward-half-open", "ABCDEFGH", [0, 1], [0, 4], "BCD"),
            ("reverse-half-open", "ABCDEFGH", [0, 4], [0, 1], "BCD"),
            ("hard-newline", "AB\r\nCD", [0, 0], [1, 2], "AB\nCD"),
            ("literal-interior-spaces", "AB  Z", [0, 0], [0, 5], "AB  Z"),
            ("wide-utf8-transport", "A界B", [0, 0], [0, 4], "A界B"),
            ("uncomposed-marks-transport", "Aq\u0301\u0308B", [0, 1], [0, 2], "q\u0301\u0308"),
        ]
        corpus = {"schema_version": 1, "cases": [
            {"id": name, "categories": ["oracle-control"], "rows": 4, "cols": 8,
             "operations": [{"write": payload}], "selection": {"start": start, "end": end}}
            for name, payload, start, end, _ in controls
        ]}
        report = capture(corpus, args.self_test, xterm=args.xterm, fragmentation=args.fragmentation)
        expected = {name: text.encode().hex() for name, _, _, _, text in controls}
        failed = [row["id"] for row in report["records"]
                  if row["status"] != "observed" or row.get("copy_hex") != expected[row["id"]]]
        _json(args.self_test / "controls.json", {"expected_hex": expected, "failed": failed})
        print(json.dumps({"oracle_controls": len(controls), "failed": failed}))
        return int(bool(failed))
    if args.corpus is None or args.output is None:
        parser.error("CORPUS and OUTPUT are required unless --self-test is used")
    if args.child:
        return _child(args.corpus, args.output, args.fragmentation)
    report = capture(args.corpus, args.output, xterm=args.xterm, fragmentation=args.fragmentation)
    failed = [row["id"] for row in report["records"] if row["status"] != "observed"]
    print(json.dumps({"version": report["oracle"]["version"], "observed": len(report["records"]) - len(failed),
                      "failed": failed, "output": str(args.output / "oracle.json")}))
    return int(bool(failed))


if __name__ == "__main__":
    raise SystemExit(main())
