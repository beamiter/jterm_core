#!/usr/bin/env python3
"""GTK3/libvte select-all -> system CLIPBOARD -> GTK reader in an isolated display."""

import argparse
import ctypes as ct
from ctypes.util import find_library
import json
from pathlib import Path
import time
from vte_reference import P, I, L, S, bind


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    options = parser.parse_args()
    gtk, vte, glib, gdk = (
        ct.CDLL(find_library(k)) for k in ("gtk-3", "vte-2.91", "glib-2.0", "gdk-3")
    )
    if not bind(gtk, "gtk_init_check", I, P, P)(None, None):
        raise SystemExit("GTK display unavailable")
    widget = bind(vte, "vte_terminal_new", P)()
    window = bind(gtk, "gtk_window_new", P, I)(0)
    bind(vte, "vte_terminal_set_scrollback_lines", None, P, L)(widget, 200)
    bind(vte, "vte_terminal_set_size", None, P, L, L)(widget, 40, 10)
    bind(gtk, "gtk_container_add", None, P, P)(window, widget)
    bind(gtk, "gtk_widget_show_all", None, P)(window)
    atom = bind(gdk, "gdk_atom_intern_static_string", P, S)(b"CLIPBOARD")
    clip = bind(gtk, "gtk_clipboard_get", P, P)(atom)
    feed = bind(vte, "vte_terminal_feed", None, P, S, ct.c_ssize_t)
    select_all = bind(vte, "vte_terminal_select_all", None, P)
    unselect = bind(vte, "vte_terminal_unselect_all", None, P)
    copy = bind(vte, "vte_terminal_copy_clipboard_format", None, P, I)
    read = bind(gtk, "gtk_clipboard_wait_for_text", P, P)
    free = bind(glib, "g_free", None, P)
    iterate = bind(glib, "g_main_context_iteration", I, P, I)

    def settle():
        until = time.monotonic() + 0.18
        while time.monotonic() < until:
            while iterate(None, 0):
                pass
            time.sleep(0.003)

    def clipboard_after(data):
        feed(widget, data, len(data))
        settle()
        select_all(widget)
        copy(widget, 1)
        raw = read(clip)
        if not raw:
            raise RuntimeError("missing GTK clipboard text")
        try:
            value = ct.string_at(raw).decode()
        finally:
            free(raw)
        unselect(widget)
        return value

    settle()
    seed = (
        "".join(f"MAIN-{n:02d}\r\n" for n in range(16))
        + "A" * 39
        + "界e\u0301  Z\r\n$ "
    )
    primary = clipboard_after(seed.encode())
    alt = clipboard_after(b"\x1b[?1049h\x1b[H" + b"ALT-ONLY")
    restored = clipboard_after(b"\x1b[?1049l")
    results = {
        "primary": primary,
        "alt": alt,
        "restored": restored,
        "main_archive_included": "MAIN-00" in primary and "MAIN-15" in primary,
        "alt_isolated": "MAIN-" not in alt and "ALT-ONLY" in alt,
        "restored_byte_exact": restored.encode() == primary.encode(),
        "joined_wide_soft_wrap": "A" * 39 + "界e\u0301  Z" in primary,
    }
    options.output.write_text(json.dumps(results, ensure_ascii=False, indent=2) + "\n")
    print({k: v for k, v in results.items() if isinstance(v, bool)})
    if not all(v for v in results.values() if isinstance(v, bool)):
        raise SystemExit(1)
    bind(gtk, "gtk_widget_destroy", None, P)(window)


if __name__ == "__main__":
    main()
