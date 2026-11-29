#!/usr/bin/env python3
"""Feed the same fixture into a realized GTK3 VteTerminal (libvte >= 0.78)."""

import argparse
import ctypes as ct
from ctypes.util import find_library
import json
import os
import pty
import select
import tty
import time
from pathlib import Path
from reference_probe import CPR, SUITES, cases

P, I, L, S = ct.c_void_p, ct.c_int, ct.c_long, ct.c_char_p


def bind(lib, name, result, *params):
    fn = getattr(lib, name)
    fn.restype, fn.argtypes = result, params
    return fn


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--suite", choices=SUITES, default="modes")
    options = parser.parse_args()
    gtk = ct.CDLL(find_library("gtk-3"))
    vte = ct.CDLL(find_library("vte-2.91"))
    glib = ct.CDLL(find_library("glib-2.0"))
    free = bind(glib, "g_free", None, P)
    init = bind(gtk, "gtk_init_check", I, P, P)
    if not init(None, None):
        raise SystemExit("GTK3 display unavailable")
    widget = bind(vte, "vte_terminal_new", P)()
    window = bind(gtk, "gtk_window_new", P, I)(0)
    bind(vte, "vte_terminal_set_size", None, P, L, L)(widget, 40, 10)
    bind(gtk, "gtk_container_add", None, P, P)(window, widget)
    bind(gtk, "gtk_widget_show_all", None, P)(window)
    iterate = bind(glib, "g_main_context_iteration", I, P, I)

    def settle():
        # Poll a bounded interval including the VTE parse and GTK frame clocks.
        end = time.monotonic() + 0.16
        while time.monotonic() < end:
            while iterate(None, 0):
                pass
            time.sleep(0.003)

    settle()
    master, slave = pty.openpty()
    tty.setraw(slave)
    foreign = bind(vte, "vte_pty_new_foreign_sync", P, I, P, P)(master, None, None)
    if not foreign:
        raise RuntimeError("VTE could not adopt PTY")
    bind(vte, "vte_terminal_set_pty", None, P, P)(widget, foreign)
    bind(ct.CDLL(find_library("gobject-2.0")), "g_object_unref", None, P)(foreign)
    rows = bind(vte, "vte_terminal_get_row_count", L, P)(widget)
    cols = bind(vte, "vte_terminal_get_column_count", L, P)(widget)
    feed = bind(vte, "vte_terminal_feed", None, P, S, ct.c_ssize_t)
    get_text = bind(vte, "vte_terminal_get_text_format", P, P, I)

    result = []
    for case in cases(options.suite):
        name, payload = case["id"], case["write"]
        data = payload.encode("utf-8")
        feed(widget, data, len(data))
        settle()
        p = get_text(widget, 1)  # VTE_FORMAT_TEXT
        try:
            text = ct.string_at(p).decode("utf-8") if p else ""
        finally:
            free(p)
        feed(widget, b"\x1b[6n", 4)
        reply = bytearray()
        deadline = time.monotonic() + 3
        while not CPR.search(reply) and time.monotonic() < deadline:
            settle()
            if select.select([slave], [], [], 0)[0]:
                reply.extend(os.read(slave, 128))
        match = CPR.search(reply)
        if not match:
            raise RuntimeError(f"missing VTE CPR at {name}, bytes {reply!r}")
        result.append(
            {"name": name, "cpr": [int(x) for x in match.groups()], "text": text}
        )
    os.close(slave)
    version = [
        bind(vte, "vte_get_" + k + "_version", ct.c_uint)()
        for k in ("major", "minor", "micro")
    ]
    options.output.write_text(
        json.dumps(
            {"libvte": version, "size": [cols, rows], "steps": result},
            ensure_ascii=False,
            indent=2,
        )
        + "\n"
    )
    bind(gtk, "gtk_widget_destroy", None, P)(window)


if __name__ == "__main__":
    main()
