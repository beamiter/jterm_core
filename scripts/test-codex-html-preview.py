#!/usr/bin/env python3
"""Test the embedded viewer, optionally with a real WebKitGTK window.

CODEX_TEST_WEBKIT=1 xvfb-run -a /usr/bin/python3 -I scripts/test-codex-html-preview.py
"""
import importlib.util
import os
from pathlib import Path
import sys
import tempfile
import time
import unittest
from unittest.mock import Mock, patch
from urllib.parse import quote

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("viewer", ROOT / "src/codex_preview/html_preview.py")
viewer = importlib.util.module_from_spec(spec)
sys.dont_write_bytecode = True
spec.loader.exec_module(viewer)


def descendants(container):
    from gi.repository import Gtk
    for child in container.get_children():
        yield child
        if isinstance(child, Gtk.Container):
            yield from descendants(child)


def key(window, keyval, modifiers=0):
    from gi.repository import Gdk, Gtk
    event = Gdk.Event.new(Gdk.EventType.KEY_PRESS)
    event.window = window.get_window()
    event.set_device(window.get_display().get_default_seat().get_keyboard())
    event.keyval = keyval
    event.state = Gdk.ModifierType(modifiers)
    keymap = Gdk.Keymap.get_for_display(window.get_display())
    event.hardware_keycode = keymap.get_entries_for_keyval(keyval).keys[0].keycode
    Gtk.main_do_event(event)


def previews():
    from gi.repository import Gtk, WebKit2

    for window in Gtk.Window.list_toplevels():
        content = window.get_child()
        if isinstance(content, Gtk.Box):
            for child in content.get_children():
                if isinstance(child, WebKit2.WebView):
                    yield window, child


def press(window, keyval, state=0, target=None):
    from gi.repository import Gdk

    target = target or window
    event = Gdk.Event.new(Gdk.EventType.KEY_PRESS)
    event.set_device(window.get_display().get_default_seat().get_keyboard())
    event.window = target.get_window()
    event.keyval = keyval
    event.state = state
    return target.emit("key-press-event", event)


native = unittest.skipUnless(os.environ.get("CODEX_TEST_WEBKIT") == "1", "needs WebKitGTK and a display")


class HtmlPreview(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.page = self.root / "天文 100% #1 '图'.HTML"
        self.page.write_bytes(b"<h1>Preview</h1>")

    def test_local_files_and_mime_types(self):
        for name, mime in [
            (self.page.name, "text/html"),
            ("页.xhtml", "application/xhtml+xml"),
            ("资源/样式 #1%.css", "text/css"),
            ("assets/chart.mjs", "text/javascript"),
            ("data.json", "application/json"),
            ("images/景色.svg", "image/svg+xml"),
        ]:
            with self.subTest(name=name):
                relative, kind = viewer.local_asset(viewer.ORIGIN + quote(name) + "?v=1#title")
                self.assertEqual((relative, kind), (Path(name), mime))
                path = self.root / name
                path.parent.mkdir(exist_ok=True)
                path.write_bytes(b"first")
                self.assertEqual(viewer.read_asset(self.root, relative), b"first")
                path.write_bytes(b"next")
                self.assertEqual(viewer.read_asset(self.root, relative), b"next")

    def test_only_the_selected_page_can_be_hidden(self):
        uri = viewer.ORIGIN + ".draft.html"
        self.assertEqual(viewer.local_asset(uri, ".draft.html")[0], Path(".draft.html"))
        with self.assertRaises(ValueError):
            viewer.local_asset(uri, "index.html")

    def test_reject_outside_or_unsupported_assets(self):
        for name in [
            "../a.js", "%2e%2e/a.js", "a/%2Ftest.css", "%2Ffile.js", ".config/app.json",
            "dir%5Cfile.js", "file.txt", "a/%ff.js", "",
        ]:
            with self.subTest(name=name), self.assertRaises((ValueError, KeyError)):
                viewer.local_asset(viewer.ORIGIN + name)
        for uri in ["file:///tmp/index.html", "https://example.invalid/", "preview://other/x.js"]:
            with self.subTest(uri=uri), self.assertRaises(ValueError):
                viewer.local_asset(uri)

    def test_reject_symlinks_pipes_and_oversized_files(self):
        (self.root / "link.js").symlink_to(self.page)
        (self.root / "dir").symlink_to(self.root)
        os.mkfifo(self.root / "pipe.js")
        with (self.root / "large.png").open("wb") as stream:
            stream.truncate(64 * 1024 * 1024 + 1)
        for path in ["link.js", "dir/link.js", "pipe.js", "large.png"]:
            with self.subTest(path=path), self.assertRaises((ValueError, OSError)):
                viewer.read_asset(self.root, Path(path))

    def test_launch_order_and_no_fallback_after_normal_close(self):
        with patch.object(sys, "argv", ["-c", str(self.page)]), \
                patch.object(viewer, "preview", return_value=True) as preview, \
                patch.object(viewer, "browser", return_value=True) as browser, \
                patch.object(os, "execlp") as desktop:
            self.assertEqual(viewer.main(), 0)
            preview.assert_called_once_with(self.page)
            browser.assert_not_called()
            preview.side_effect = ImportError
            self.assertEqual(viewer.main(), 0)
            browser.assert_called_once_with(self.page)
            desktop.assert_not_called()
            browser.return_value = False
            viewer.main()
            desktop.assert_called_once_with("xdg-open", "xdg-open", str(self.page))

    def test_invalid_page_never_launches(self):
        with patch.object(viewer, "preview") as preview, patch.object(viewer, "browser") as browser:
            for path in ["relative.html", self.root, self.root / "missing.htm", Path(__file__)]:
                with patch.object(sys, "argv", ["-c", str(path)]):
                    self.assertEqual(viewer.main(), 1)
            preview.assert_not_called()
            browser.assert_not_called()

    def test_live_reload_is_bounded_and_cancels_pending_work(self):
        gio, glib, refresh, warn = Mock(), Mock(), Mock(), Mock()
        monitor = gio.File.new_for_path.return_value.monitor_file.return_value
        live = viewer.LiveReload(self.root, refresh, warn, gio, glib)
        live.LIMIT = 1
        relative = Path("a.css")
        live.served(relative)
        gio.File.new_for_path.assert_not_called()
        live.enable(True)
        live.served(relative)
        live.served(Path("other.js"))
        gio.File.new_for_path.assert_called_once_with(str(self.root / relative))
        warn.assert_called_once()
        changed = gio.FileMonitorEvent.CHANGED
        live.changed(monitor, None, None, changed, relative)
        live.changed(monitor, None, None, changed, relative)
        glib.source_remove.assert_called_once_with(glib.timeout_add.return_value)
        self.assertFalse(live.flush())
        refresh.assert_called_once()
        live.changed(monitor, None, None, changed, relative)
        live.enable(False)
        monitor.cancel.assert_called_once()
        self.assertIsNone(live.pending)
        self.assertEqual(glib.source_remove.call_count, 2)
        live.changed(monitor, None, None, changed, relative)
        self.assertIsNone(live.pending)
        live.enable(True)
        live.reset()
        self.assertFalse(live.files)
        self.assertFalse(live.monitors)

    def test_recovery_requires_a_previous_read_on_the_same_page(self):
        gio, glib, refresh, warn = Mock(), Mock(), Mock(), Mock()
        live = viewer.LiveReload(self.root, refresh, warn, gio, glib)
        live.enable(True)
        name = Path("theme.css")
        css = self.root / name
        css.write_bytes(b"before")
        live.reset("index.html")
        self.assertEqual(live.read(name), b"before")
        old = live.monitors[name]
        css.unlink()
        events = gio.FileMonitorEvent
        live.changed(old, None, None, events.DELETED, name)
        self.assertIsNone(live.pending)
        warn.assert_called_once()

        # Even an interrupted first load should keep a previously served
        # file eligible. Unserved paths and stale events stay ignored.
        live.reset("index.html#chapter")
        old.cancel.assert_called_once()
        gio.File.new_for_path.return_value.monitor_file.return_value = Mock()
        for missing in [name, Path("unknown.css")]:
            with self.assertRaises(FileNotFoundError):
                live.read(missing)
        self.assertEqual(set(live.monitors), {name})
        live.changed(old, None, None, events.CREATED, name)
        self.assertIsNone(live.pending)
        live.changed(live.monitors[name], None, None, events.CREATED, name)
        self.assertIsNone(live.pending)
        live.finished(200)
        self.assertIsNotNone(live.pending)
        live.reset("other.html")
        self.assertIsNone(live.pending)
        with self.assertRaises(FileNotFoundError):
            live.read(name)
        self.assertFalse(live.monitors)
        refresh.assert_not_called()

    def test_saves_during_load_coalesce_and_cancel_on_pause_or_navigation(self):
        gio, glib, refresh = Mock(), Mock(), Mock()
        live = viewer.LiveReload(self.root, refresh, Mock(), gio, glib)
        name = Path("index.html")
        live.enable(True)
        for action in ("pause", "navigate", "finish", "terminate"):
            glib.timeout_add.reset_mock()
            refresh.reset_mock()
            live.reset("index.html")
            live.served(name)
            old = live.monitors[name]
            for _ in range(3):
                live.changed(old, None, None, gio.FileMonitorEvent.CHANGED, name)
            glib.timeout_add.assert_not_called()
            if action == "pause":
                live.enable(False)
                live.enable(True)
            elif action == "navigate":
                live.reset("other.html")
                live.changed(old, None, None, gio.FileMonitorEvent.CREATED, name)
            live.finished(None if action == "terminate" else 200)
            refresh.assert_not_called()
            if action in ("pause", "navigate"):
                glib.timeout_add.assert_not_called()
            else:
                glib.timeout_add.assert_called_once_with(300, live.flush)
                self.assertFalse(live.flush())
                refresh.assert_called_once()

    def test_missing_page_preserves_only_the_last_successful_dependencies(self):
        live = viewer.LiveReload(self.root, Mock(), Mock(), Mock(), Mock())
        live.enable(True)
        page, style = Path("index.html"), Path("theme.css")
        (self.root / page).write_text("before")
        (self.root / style).write_text("body {}")
        live.reset("index.html")
        live.read(page)
        live.finished(200)
        live.read(style)  # A dependency requested after load completion.
        (self.root / page).unlink()
        (self.root / style).unlink()
        for _ in range(2):
            live.reset("index.html#chapter")
            with self.assertRaises(FileNotFoundError):
                live.read(page)
            live.finished(404)
            self.assertEqual(set(live.monitors), {page})

        (self.root / page).write_text("after")
        live.reset("index.html")
        live.read(page)
        for missing in [style, Path("never-served.js")]:
            with self.assertRaises(FileNotFoundError):
                live.read(missing)
        self.assertEqual(set(live.monitors), {page, style})
        live.finished(200)

        # A successful page version that drops the stylesheet retires it.
        live.reset("index.html")
        live.read(page)
        live.finished(200)
        live.reset("index.html")
        with self.assertRaises(FileNotFoundError):
            live.read(style)
        self.assertFalse(live.monitors)

    def test_recovery_never_watches_a_symlink_replacement(self):
        live = viewer.LiveReload(self.root, Mock(), Mock(), Mock(), Mock())
        live.enable(True)
        name = Path("theme.css")
        css = self.root / name
        css.write_bytes(b"before")
        live.reset("index.html")
        live.read(name)
        live.finished(200)
        css.unlink()
        css.symlink_to(self.page)
        live.reset("index.html")
        with self.assertRaises(OSError):
            live.read(name)
        self.assertFalse(live.monitors)

    def test_live_recovery_only_tracks_known_paths_requested_by_the_same_page(self):
        gio, glib = Mock(), Mock()
        live = viewer.LiveReload(self.root, Mock(), Mock(), gio, glib)
        live.enable(True)
        live.reset("doc")
        asset = Path("chart.css")
        other = Path("old.js")
        for relative in (asset, other):
            (self.root / relative).write_bytes(b"original")
            self.assertEqual(live.read(relative), b"original")
        (self.root / asset).unlink()
        live.reset("doc")
        for relative in (asset, Path("never-served.css")):
            with self.assertRaises(FileNotFoundError):
                live.read(relative)
        self.assertEqual(set(live.monitors), {asset})
        glib.timeout_add.assert_not_called()
        live.enable(False)
        self.assertFalse(live.monitors)
        live.enable(True)
        self.assertEqual(set(live.monitors), {asset})
        live.reset("different")
        with self.assertRaises(FileNotFoundError):
            live.read(asset)
        self.assertFalse(live.monitors)

        # A previously served file replaced by a symlink still fails closed.
        (self.root / asset).write_bytes(b"recovered")
        self.assertEqual(live.read(asset), b"recovered")
        live.reset("different")
        (self.root / asset).unlink()
        (self.root / asset).symlink_to(self.page)
        with self.assertRaises(OSError):
            live.read(asset)
        self.assertFalse(live.monitors)

    def test_live_recovery_ignores_only_the_fragment(self):
        live = viewer.LiveReload(self.root, Mock(), Mock(), Mock(), Mock())
        uri = viewer.ORIGIN + "a%23b.html?mode=full"
        self.assertEqual(viewer.document_uri(uri + "#one"), uri)
        self.assertEqual(viewer.document_uri(uri), uri)
        live.reset(uri + "#one")
        asset = Path("chart.css")
        live.served(asset)
        live.reset(uri + "#two")
        self.assertEqual(live.previous, {asset})
        live.served(asset)
        live.reset(uri.replace("full", "compact") + "#two")
        self.assertFalse(live.previous)

    def test_zoom_steps_are_reversible_and_bounded(self):
        step = viewer.PageZoom.step
        self.assertEqual(step(30, -1), 30)
        self.assertEqual(step(300, 1), 300)
        for low, high in zip(viewer.PageZoom.LEVELS, viewer.PageZoom.LEVELS[1:]):
            self.assertEqual(step(low, 1), high)
            self.assertEqual(step(high, -1), low)
            self.assertEqual(step(high, 0), 100)
        # If WebKit reports an intermediate scale, find its adjacent levels.
        self.assertEqual((step(115, -1), step(115, 1)), (110, 125))

    def test_live_reload_reuses_only_approved_watches_and_ignores_backup_names(self):
        gio, glib, refresh = Mock(), Mock(), Mock()
        gio.File.new_for_path.side_effect = lambda _: Mock()
        events = gio.FileMonitorEvent
        live = viewer.LiveReload(self.root, refresh, Mock(), gio, glib)
        page, style, script = Path("page.html"), Path("theme.css"), Path("main.js")
        live.LIMIT = 2
        live.enable(True)
        live.reset(str(page))
        live.served(page)
        live.served(style)
        live.finished(200)
        original, css = live.monitors[page], live.monitors[style]
        backup = Mock()
        backup.get_path.return_value = str(self.root / "page.bak")
        live.changed(original, None, None, events.CHANGED, page)
        live.changed(original, None, None, events.DELETED, page)
        live.changed(original, backup, None, events.CREATED, page)
        live.changed(css, None, None, events.CHANGED, style)
        self.assertIsNone(live.pending)
        live.reset(str(page))
        for relative in (page, script):
            with self.assertRaises(FileNotFoundError):
                live.read(relative)
        live.finished(404)
        self.assertEqual(live.files, {page})
        self.assertEqual(live.monitors, {page: original})
        live.changed(css, None, None, events.CREATED, style)
        self.assertIsNone(live.pending)
        live.changed(original, None, None, events.CREATED, page)
        self.assertIsNotNone(live.pending)
        live.flush()
        refresh.assert_called_once()
        live.reset(str(page))
        live.served(page)
        live.served(script)
        css.cancel.assert_called_once()
        self.assertEqual(set(live.monitors), {page, script})
        live.reset("elsewhere.html")
        with self.assertRaises(FileNotFoundError):
            live.read(script)
        self.assertFalse(live.monitors)
        original.cancel.assert_called_once()

    def test_watch_budget_includes_dormant_watches_during_dependency_turnover(self):
        gio = Mock()
        gio.File.new_for_path.side_effect = lambda _: Mock()
        live = viewer.LiveReload(self.root, Mock(), Mock(), gio, Mock())
        live.enable(True)
        live.reset("page.html")
        for i in range(live.LIMIT):
            live.served(Path(f"old-{i}.css"))
        live.finished(200)
        old = live.monitors.copy()
        live.reset("page.html#same")
        for i in range(live.LIMIT):
            live.served(Path(f"new-{i}.css"))
            self.assertEqual(len(live.monitors) + len(live.reusable), live.LIMIT)
        for relative, monitor in old.items():
            monitor.cancel.assert_called_once()
            live.changed(monitor, None, None, gio.FileMonitorEvent.CHANGED, relative)
        live.finished(200)
        self.assertIsNone(live.pending)
        self.assertFalse(live.overflow)

    def test_live_read_interrupted_mid_save_only_recovers_approved_paths(self):
        live = viewer.LiveReload(self.root, Mock(), Mock(), Mock(), Mock())
        live.enable(True)
        relative = Path(self.page.name)
        uri = viewer.ORIGIN + quote(self.page.name)
        live.reset(uri)
        live.read(relative)
        live.finished(200)
        monitor = live.monitors[relative]
        live.reset(uri)
        with patch.object(viewer, "read_asset", side_effect=viewer.AssetChanged):
            for name in (relative, Path("new.css")):
                with self.assertRaises(viewer.AssetChanged):
                    live.read(name)
        self.assertEqual(live.monitors, {relative: monitor})
        self.assertTrue(live.page_missing)
        live.finished(404)
        live.changed(monitor, None, None, live.gio.FileMonitorEvent.CREATED, relative)
        self.assertIsNotNone(live.pending)

    def test_zoom_step_reset_and_bounds(self):
        self.assertEqual(viewer.zoom_level(1, 1), 1.15)
        self.assertEqual(viewer.zoom_level(1.15, -1), 1)
        for step, limit in [(1, 3), (-1, .3)]:
            level = 1
            for _ in range(20):
                level = viewer.zoom_level(level, step)
                self.assertLessEqual(level, 3)
                self.assertGreaterEqual(level, .3)
            self.assertEqual(level, limit)
            self.assertEqual(viewer.zoom_level(level, 0), 1)

    def preview_until(self, check, interval=100):
        """Pump a private GTK window until all assertions complete, even on failure."""
        from gi.repository import GLib

        deadline = time.monotonic() + 20
        errors = []
        complete = False

        def failed(_kind, error, _traceback):
            # GObject signals swallow Python exceptions by default.
            from gi.repository import Gtk
            errors.append(error)
            for window, _ in previews():
                window.destroy()
            if Gtk.main_level():
                Gtk.main_quit()

        def tick():
            nonlocal complete
            if time.monotonic() >= deadline:
                self.fail("Timed out waiting for the WebKit preview")
            for window, view in previews():
                if check(window, view):
                    complete = True
                    if window.get_visible():
                        window.destroy()
                    return False
            return True

        source = GLib.timeout_add(interval, tick)
        try:
            with patch.object(sys, "excepthook", failed):
                self.assertTrue(viewer.preview(self.page))
        finally:
            if GLib.MainContext.default().find_source_by_id(source):
                GLib.source_remove(source)
        if errors:
            raise errors[0]
        self.assertTrue(complete, "Preview closed before all checks finished")

    def page_search(self, match_case=False):
        view, gtk = Mock(), Mock()
        view.is_loading.return_value = False
        gtk.ToggleButton.side_effect = [Mock(), Mock()]
        flags = Mock(CASE_INSENSITIVE=1, WRAP_AROUND=2, BACKWARDS=4, AT_WORD_STARTS=8)
        search = viewer.PageFind(view, Mock(), gtk, flags)
        search.case.get_active.return_value = match_case
        search.word_starts.get_active.return_value = False
        search.bar.get_search_mode.return_value = True
        return search

    def test_find_coalesces_requests_and_ignores_stale_counts(self):
        search = self.page_search()
        finder, entry, flags = search.finder, search.entry, search.flags
        handlers = dict(call.args for call in entry.connect.call_args_list)

        for text in ("a", "ab", "abc"):
            entry.get_text.return_value = text
            handlers["changed"](entry)
            handlers["search-changed"](entry)
        finder.count_matches.assert_called_once_with("a", flags.CASE_INSENSITIVE | flags.WRAP_AROUND, search.LIMIT)
        search.case.get_active.return_value = True
        search.options_changed()
        search.counted(finder, 99)
        search.matches.set_text.assert_called_with("Searching…")
        self.assertEqual(finder.count_matches.call_count, 2)
        finder.count_matches.assert_called_with("abc", flags.WRAP_AROUND, search.LIMIT)

        # Even the same query on a new document needs a fresh count. A
        # delayed entry notification must leave the restored scroll alone.
        search.reset()
        search.loaded()
        finder.search.reset_mock()
        handlers["search-changed"](entry)
        finder.search.assert_not_called()
        search.counted(finder, 55)
        search.matches.set_text.assert_called_with("")
        self.assertEqual(finder.count_matches.call_count, 3)
        search.counted(finder, search.LIMIT + 1)
        search.matches.set_text.assert_called_with("1000+ matches")

    def test_find_coalesces_totals_without_dropping_navigation(self):
        search = self.page_search()
        finder = search.finder
        search.entry.get_text.return_value = "needle"
        search.loaded()  # A Live recount does not move to the first match.
        finder.search.assert_not_called()
        search.find()
        search.find()
        search.find(back=True)
        finder.search.assert_called_once()
        finder.search_next.assert_called_once()
        finder.search_previous.assert_called_once()
        self.assertEqual(finder.count_matches.call_count, 1)
        search.counted(finder, 0)  # Predates the navigation, even for the same term.
        search.matches.set_text.assert_not_called()
        self.assertEqual(finder.count_matches.call_count, 2)
        search.counted(finder, 3)
        search.matches.set_text.assert_called_once_with("3 matches")

    def test_find_does_not_dispatch_counts_for_superseded_terms_or_options(self):
        search = self.page_search()
        finder, entry = search.finder, search.entry
        for i in range(256):
            entry.get_text.return_value = f"章节{i}"
            search.case.get_active.return_value = i % 2 == 1
            search.word_starts.get_active.return_value = i % 3 == 0
            search.changed(entry)
            search.find(back=True)
        # All requested jumps are delivered, while only two totals are needed.
        self.assertEqual(finder.search.call_count, 256)
        self.assertEqual(finder.count_matches.call_count, 1)
        search.counted(finder, 44)
        finder.count_matches.assert_called_with(
            "章节255", search.flags.WRAP_AROUND | search.flags.AT_WORD_STARTS, search.LIMIT)
        self.assertEqual(finder.count_matches.call_count, 2)
        search.matches.set_text.assert_called_with("Searching…")
        search.counted(finder, 1)
        search.matches.set_text.assert_called_with("1 match")

    @native
    def test_find_and_live_resume_after_web_process_termination(self):
        self.page.write_text("<title>before</title>First")
        phase = 0
        status = entry = None

        def check_page(window, view):
            nonlocal phase, status, entry
            from gi.repository import Gdk, Gtk

            if phase == 0 and view.get_title() == "before" and not view.is_loading():
                press(window, Gdk.KEY_f, Gdk.ModifierType.CONTROL_MASK)
                entry = window.get_focus()
                status = next(w for w in entry.get_parent().get_children() if isinstance(w, Gtk.Label))
                entry.set_text("First")
            elif phase == 1 and status.get_text() == "1 match":
                view.terminate_web_process()
            elif phase == 2 and window.get_titlebar().get_subtitle().startswith("Page stopped"):
                entry.set_text("Recovered")
                press(window, Gdk.KEY_F3)
                self.assertEqual(status.get_text(), "Waiting…")
                self.page.write_text("<title>after</title>Recovered Recovered")
            elif phase == 3 and view.get_title() == "after" and status.get_text() == "2 matches":
                self.assertIs(window.get_focus(), entry)
                self.assertEqual(entry.get_text(), "Recovered")
                return True
            else:
                return False
            phase += 1

        self.preview_until(check_page)

    def test_find_rejects_overflow_until_edited_even_after_live_reload(self):
        search = self.page_search()
        finder, entry = search.finder, search.entry
        entry.get_text.return_value = "earlier"
        search.find()
        finder.search.reset_mock()
        finder.count_matches.reset_mock()

        term = "章节" * 512
        entry.get_text.return_value = term + "尾"
        search.changed(entry)
        finder.search_finish.assert_called_once_with()
        search.matches.set_text.assert_called_with("Max 1024 chars")
        search.find()
        search.find(back=True)
        search.options_changed()
        search.reset()
        search.loaded()
        search.counted(finder, 99)  # Late count for the earlier valid term.
        search.matches.set_text.assert_called_with("Max 1024 chars")
        finder.search.assert_not_called()
        finder.search_next.assert_not_called()
        finder.search_previous.assert_not_called()
        finder.count_matches.assert_not_called()

        entry.get_text.return_value = term
        search.changed(entry)
        search.find()
        finder.search.assert_called_once_with(term, search.options(), search.LIMIT)
        finder.count_matches.assert_called_once_with(term, search.options(), search.LIMIT)
        search.counted(finder, 1)
        search.matches.set_text.assert_called_with("1 match")

    def test_find_recovers_if_f3_is_pressed_while_webkit_is_stopped(self):
        search = self.page_search(match_case=True)
        search.entry.get_text.return_value = "first"
        search.recount()
        search.process_stopped()
        search.entry.get_text.return_value = "second"
        search.changed(search.entry)
        search.find()
        search.finder.search.assert_not_called()
        self.assertEqual(search.finder.count_matches.call_count, 1)
        search.reset()
        search.loaded()
        search.finder.count_matches.assert_called_with("second", search.flags.WRAP_AROUND, search.LIMIT)
        search.counted(search.finder, 1)
        search.matches.set_text.assert_called_with("1 match")

    def test_find_keeps_committed_text_when_input_method_is_cancelled(self):
        search = self.page_search(match_case=True)
        finder, entry = search.finder, search.entry
        entry.get_text.return_value = "章"
        handlers = dict(call.args for call in entry.connect.call_args_list)
        handlers["changed"](entry)
        handlers["preedit-changed"](entry, "jie")
        handlers["activate"](entry)
        finder.search.assert_not_called()
        handlers["search-changed"](entry)
        finder.search.assert_called_once_with("章", search.flags.WRAP_AROUND, search.LIMIT)
        handlers["activate"](entry)
        finder.search_next.assert_not_called()
        handlers["preedit-changed"](entry, "")
        handlers["activate"](entry)
        finder.search_next.assert_called_once_with()

    def test_page_find_debounces_steps_and_reports_bounded_counts(self):
        find = self.page_search()
        controller, status = find.finder, find.matches.set_text
        find.entry.get_text.return_value = "中文"
        find.changed(find.entry)
        find.find(back=True)
        find.find(step=False)
        controller.search.assert_called_once_with("中文", 7, find.LIMIT)
        find.counted(controller, 1)
        status.assert_called_with("1 match")
        find.find()
        controller.search_next.assert_called_once_with()
        find.find(back=True)
        controller.search_previous.assert_called_once_with()
        find.entry.get_text.return_value = "new"
        find.case.get_active.return_value = True
        find.options_changed()
        controller.search.assert_called_with("new", 2, find.LIMIT)
        find.counted(controller, 2)  # Previous search.
        find.counted(controller, 2**32 - 1)
        status.assert_called_with(f"{find.LIMIT}+ matches")
        find.find()
        find.counted(controller, 0)
        status.assert_called_with("No matches")
        find.entry.get_text.return_value = ""
        find.changed(find.entry)
        find.counted(controller, 42)
        status.assert_called_with("")

    def test_page_find_reload_counts_only_until_navigation(self):
        find = self.page_search()
        controller, status = find.finder, find.matches.set_text
        find.entry.get_text.return_value = "text"
        find.find()
        find.counted(controller, 2)
        controller.reset_mock()
        find.begin_load()
        find.loaded(find.loading)
        controller.count_matches.assert_called_once_with("text", 3, find.LIMIT)
        controller.search.assert_not_called()
        find.counted(controller, 3)
        find.counted(controller, 9)
        status.assert_called_with("3 matches")
        find.find()
        controller.search.assert_called_once_with("text", 3, find.LIMIT)
        find.counted(controller, 2)
        find.counted(controller, 7)
        status.assert_called_with("2 matches")
        find.reset()
        find.counted(controller, 12)
        status.assert_called_with("")

    def test_page_find_uses_latest_intent_after_loading(self):
        find = self.page_search()
        controller = find.finder
        find.begin_load()
        first = find.loading
        find.entry.get_text.return_value = "text"
        find.changed(find.entry)
        find.find()
        find.find(back=True)
        find.find(step=False)
        find.begin_load()
        find.loaded(first)
        controller.search.assert_not_called()
        find.loaded(find.loading)
        controller.search.assert_called_once_with("text", 7, find.LIMIT)
        find.begin_load()
        find.find(back=True)
        find.entry.get_text.return_value = "new"
        find.case.get_active.return_value = True
        find.options_changed()
        find.loaded(find.loading)
        controller.search.assert_called_with("new", 2, find.LIMIT)
        find.begin_load()
        find.find(back=True)
        find.entry.get_text.return_value = ""
        find.changed(find.entry)
        find.loaded(find.loading)
        self.assertEqual(controller.search.call_count, 2)

    @native
    @patch.dict(os.environ, JTERM_PREVIEW_ZOOM="percent")
    def test_zoom_toolbar_and_shortcuts_share_level_across_live_reload(self):
        self.page.write_text("<title>before</title>preview")
        stage = 0

        def check_page(window, view):
            nonlocal stage
            from gi.repository import Gdk, Gtk
            header = window.get_titlebar()
            children = header.get_children()
            external = next(b for b in children if (b.get_tooltip_text() or "").startswith("Open original"))
            group = next(child for child in children if isinstance(child, Gtk.Box))
            smaller, reset, larger = group.get_children()
            entry = next(c for c in descendants(window) if isinstance(c, Gtk.SearchEntry))
            ctrl = Gdk.ModifierType.CONTROL_MASK

            def check_level(percent):
                self.assertEqual(round(view.get_zoom_level() * 100), percent)
                self.assertEqual(reset.get_label(), f"{percent}%")
                self.assertEqual(smaller.get_sensitive(), percent > 30)
                self.assertEqual(larger.get_sensitive(), percent < 300)
                self.assertTrue(entry.is_focus())

            if stage == 0 and view.get_title() == "before":
                key(window, Gdk.KEY_f, ctrl)
                entry.set_text("preview")
                check_level(100)
                for k, percent in [
                    (Gdk.KEY_equal, 115), (Gdk.KEY_minus, 100), (Gdk.KEY_plus, 115),
                    (Gdk.KEY_KP_0, 100), (Gdk.KEY_KP_Add, 115), (Gdk.KEY_KP_Subtract, 100),
                ]:
                    key(window, k, ctrl)
                    check_level(percent)
                stage = 1
            elif stage == 1:
                if window.get_size().width > 640:
                    window.resize(620, 540)
                    return False
                self.assertFalse(external.get_label())
                self.assertIsNotNone(external.get_image())
                self.assertTrue(all(b.get_mapped() for b in group.get_children()))
                self.assertGreaterEqual(group.get_allocated_width(), group.get_preferred_width().minimum_width)
                for _ in range(12):
                    smaller.clicked()
                check_level(30)
                key(window, Gdk.KEY_minus, ctrl)
                check_level(30)
                for _ in range(20):
                    larger.clicked()
                check_level(300)
                reset.clicked()
                check_level(100)
                larger.clicked()
                check_level(115)
                self.page.write_text("<title>after</title>preview updated")
                stage = 2
            elif stage == 2 and view.get_title() == "after" and not view.is_loading():
                check_level(115)
                self.assertEqual(entry.get_text(), "preview")
                key(window, Gdk.KEY_0, ctrl)
                check_level(100)
                window.resize(1120, 760)
                stage = 3
            return stage == 3 and external.get_label() == "Open in browser"

        self.preview_until(check_page)
        self.assertEqual(stage, 3)

    @native
    def test_find_navigates_rendered_text_and_preserves_scroll_on_save(self):
        def write_page(extra):
            self.page.write_text(
                '<!doctype html><body style="height:4600px">测试 Alpha'
                '<div style="margin-top:2100px">测试 ALPHA</div>'
                f'<p>{extra}</p>'
                '<script>history.scrollRestoration = "manual";'
                'setInterval(() => document.title = String(scrollY), 50)</script>'
            )

        write_page("")
        steps = []

        def check_page(window, view):
            from gi.repository import Gdk, Gtk, WebKit2
            bar = window.get_child().get_children()[0]
            query = next(child for child in descendants(bar) if isinstance(child, Gtk.SearchEntry))
            row = query.get_parent().get_children()
            case = next(w for w in row if isinstance(w, Gtk.ToggleButton))
            result = next(w for w in row if isinstance(w, Gtk.Label))
            count = result.get_text()
            top = view.get_title() or ""
            if not steps and top == "0":
                key(window, Gdk.KEY_f, Gdk.ModifierType.CONTROL_MASK)
                for _ in range(2):
                    key(window, Gdk.KEY_R, Gdk.ModifierType.CONTROL_MASK | Gdk.ModifierType.SHIFT_MASK)
                    self.assertTrue(query.is_focus())
                query.set_text("测试 Alpha")
                steps.append("open")
            elif steps == ["open"] and count == "2 matches":
                case.set_active(True)
                steps.append("case")
            elif len(steps) == 2 and count == "1 match":
                query.set_text("测试")
                steps.append("edit")
            elif len(steps) == 3 and count == "2 matches":
                key(window, Gdk.KEY_Return)
                steps.append("next")
            elif len(steps) == 4 and top.isdigit() and int(top) > 1000:
                key(window, Gdk.KEY_Return, Gdk.ModifierType.SHIFT_MASK)
                steps.append("previous")
            elif len(steps) == 5 and top == "0":
                key(window, Gdk.KEY_F3)
                steps.append("F3")
            elif len(steps) == 6 and top.isdigit() and int(top) > 1000:
                write_page("测试")
                steps.append("save")
            elif len(steps) == 7 and count == "3 matches" and top.isdigit() and int(top) > 1000:
                def find_while_loading(_view, event):
                    if event == WebKit2.LoadEvent.STARTED:
                        query.set_text("测试 Alpha")
                        key(window, Gdk.KEY_F3)
                        steps.append("loading")

                view.connect("load-changed", find_while_loading)
                write_page("updated")
                steps.append("reload")
            elif len(steps) == 9 and count == "1 match" and top == "0":
                key(window, Gdk.KEY_Escape)
                steps.append((bar.get_search_mode(), result.get_text()))
            return len(steps) == 10

        self.preview_until(check_page)
        self.assertEqual(steps, [
            "open", "case", "edit", "next", "previous", "F3", "save", "reload", "loading", (False, "")
        ])

    @native
    def test_live_recovers_missing_page_and_styles_after_atomic_replacements(self):
        style = self.root / "theme.css"
        backup = self.root / "page.bak"
        self.page.write_text(
            '<!doctype html><link rel="stylesheet" href="theme.css">'
            '<body><script>document.title = getComputedStyle(document.body)'
            '.getPropertyValue("--theme") || "missing"</script>'
        )

        def replace(name):
            temp = style.with_suffix(".tmp")
            temp.write_text(f"body{{--theme:{name}}}")
            temp.replace(style)

        replace("original")
        loads = []
        stage = 0
        since = 0

        def check_page(window, view):
            nonlocal stage, since
            from gi.repository import WebKit2
            title = view.get_title()
            if stage == 0 and title == "original":
                def record(_view, event):
                    if event == WebKit2.LoadEvent.STARTED:
                        loads.append(event)

                view.connect("load-changed", record)
                self.page.rename(backup)
                replace("duringGap")
                since = time.monotonic()
                stage = 1
            elif stage == 1 and time.monotonic() - since > .8:
                self.assertEqual(loads, [], "keep the last good page during a rename")
                self.assertEqual(title, "original")
                view.reload_bypass_cache()
                stage = 2
            elif stage == 2 and loads and not view.is_loading():
                self.assertEqual(view.get_main_resource().get_response().get_status_code(), 404)
                self.assertIn("Waiting for page", window.get_titlebar().get_subtitle())
                style.unlink()
                backup.replace(self.page)
                stage = 3
            elif stage == 3 and title == "missing":
                for name in ("first", "second", "third"):
                    replace(name)
                stage = 4
            elif stage == 4 and title == "third":
                replace("final")
                stage = 5
            elif stage == 5 and title == "final":
                self.page.write_text("<title>standalone</title>")
                stage = 6
            elif stage == 6 and title == "standalone" and not view.is_loading():
                replace("unused")
                since = time.monotonic()
                stage = 7
            return stage == 7 and time.monotonic() - since > .8

        self.preview_until(check_page)
        self.assertEqual(len(loads), 5)

    @native
    @patch.dict(os.environ, JTERM_PREVIEW_ZOOM="steps")
    def test_zoom_controls_shortcuts_and_live_reload(self):
        self.page.write_text("<!doctype html><title>before</title>Preview")
        steps = []

        def check_page(window, view):
            from gi.repository import Gdk, Gtk

            if view.is_loading():
                return False
            buttons = window.get_titlebar().get_children()
            menu = next(b for b in buttons if isinstance(b, Gtk.MenuButton))
            minus, reset, plus = menu.get_popover().get_child().get_children()
            ctrl = Gdk.ModifierType.CONTROL_MASK
            if not steps and view.get_title() == "before":
                self.assertEqual(menu.get_label(), "100%")
                press(window, Gdk.KEY_equal, ctrl)
                press(window, Gdk.KEY_KP_Add, ctrl)
                self.assertAlmostEqual(view.get_zoom_level(), 1.25)
                self.assertEqual(menu.get_label(), "125%")
                press(window, Gdk.KEY_KP_Subtract, ctrl)
                self.assertEqual(menu.get_label(), "110%")
                press(window, Gdk.KEY_0, ctrl)
                self.assertEqual(menu.get_label(), "100%")
                window.resize(680, 480)
                steps.append("keys")
            elif steps == ["keys"] and window.get_size().width < 760:
                external = next(b for b in buttons if b.get_tooltip_text()
                                and "Open original" in b.get_tooltip_text())
                self.assertTrue(external.get_image().get_visible())
                self.assertEqual(external.get_label(), "")
                self.assertTrue(menu.get_mapped())
                menu.set_active(True)
                view.set_zoom_level(3)
                self.assertFalse(plus.get_sensitive())
                view.set_zoom_level(.3)
                self.assertFalse(minus.get_sensitive())
                reset.clicked()
                self.assertEqual(menu.get_label(), "100%")
                plus.clicked()
                self.assertEqual(menu.get_label(), "110%")
                press(window, Gdk.KEY_Escape)
                self.assertFalse(menu.get_active())
                self.page.write_text("<!doctype html><title>after</title>Updated")
                steps.append("menu")
            elif view.get_title() == "after":
                self.assertAlmostEqual(view.get_zoom_level(), 1.1)
                self.assertEqual(menu.get_label(), "110%")
                press(window, Gdk.KEY_KP_0, ctrl)
                self.assertEqual(view.get_zoom_level(), 1.0)
                steps.append("live")
                return True

        self.preview_until(check_page)
        self.assertEqual(steps, ["keys", "menu", "live"])

    @native
    def test_live_recovers_reading_position_when_page_is_restored_after_reload(self):
        css = self.root / "style.css"
        css.write_text("body { color: navy }")
        self.page.write_text(
            '<!doctype html><link rel="stylesheet" href="style.css">'
            '<body style="margin:0;height:4000px"><a href="#section"></a>'
            '<div style="height:900px"></div><section id="section">Reading</section>'
            '<script>onload = () => {document.querySelector("a").click();'
            'setTimeout(() => document.title = "before/" + scrollY, 300);};</script>'
        )
        steps = []
        waiting = None

        def check_page(window, view):
            from gi.repository import Gdk
            nonlocal waiting
            now = time.monotonic()
            if view.is_loading():
                return False
            subtitle = window.get_titlebar().get_subtitle()
            if not steps and view.get_title() == "before/900":
                self.assertTrue(view.get_uri().endswith("#section"))
                # Force a real 404 with F5 during the editor's save gap.
                self.page.rename(self.root / "backup")
                css.write_text("body { color: green }")
                press(window, Gdk.KEY_F5)
                steps.append("moved")
            elif steps == ["moved"] and subtitle.startswith("Waiting for page"):
                if view.get_main_resource().get_response().get_status_code() != 404:
                    return False
                waiting = now
                steps.append("waiting")
            elif waiting and steps[-1] == "waiting" and now - waiting > 0.6:
                temp = self.root / "replacement.tmp"
                temp.write_text(
                    '<!doctype html><body style="height:4000px">'
                    '<script>history.scrollRestoration = "manual";'
                    'setTimeout(() => document.title = "after/" + scrollY, 450);</script>'
                )
                temp.replace(self.page)
                steps.append("restored")
            elif steps and steps[-1] == "restored" and view.get_title() == "after/900":
                self.assertEqual(subtitle, "Local web preview")
                steps.append("resumed")
                return True

        self.preview_until(check_page)
        self.assertEqual(steps, ["moved", "waiting", "restored", "resumed"])

    @native
    def test_find_navigates_keeps_focus_and_recounts_on_save(self):
        self.page.write_text(
            '<!doctype html><body style="height:6000px">中文Alpha'
            '<p style="margin-top:2000px">中文ALPHA</p>'
            '<p style="margin-top:2000px">中文alpha</p>'
            '<script>setInterval(() => document.title = String(scrollY), 60)</script>'
        )
        steps = []
        entry = status = None

        def check_page(window, view):
            nonlocal entry, status
            from gi.repository import Gdk, Gtk

            if view.is_loading() or not (view.get_title() or "").isdigit():
                return False
            top = int(view.get_title())
            if not steps:
                press(window, Gdk.KEY_f, Gdk.ModifierType.CONTROL_MASK)
                entry = window.get_focus()
                if not isinstance(entry, Gtk.SearchEntry):
                    return False
                status = next(c for c in entry.get_parent().get_children() if isinstance(c, Gtk.Label))
                entry.set_text("中文alpha")
                steps.append("opened")
            elif steps[-1] == "opened" and status.get_text() == "3 matches":
                entry.emit("activate")
                steps.append("next")
            elif steps[-1] == "next" and 1000 < top < 3000:
                press(window, Gdk.KEY_Return, Gdk.ModifierType.SHIFT_MASK, entry)
                steps.append("previous")
            elif steps[-1] == "previous" and top < 100:
                press(window, Gdk.KEY_F3, Gdk.ModifierType.SHIFT_MASK)
                steps.append("wrapped")
            elif steps[-1] == "wrapped" and top > 3000:
                self.page.write_text(self.page.read_text() + "<p>中文alpha</p>")
                steps.append("saved")
            elif steps[-1] == "saved" and status.get_text() == "4 matches" and top > 3000:
                if window.get_focus() is entry and entry.get_text() == "中文alpha":
                    entry.set_text("missing")
                    steps.append("retained")
            elif steps[-1] == "retained" and status.get_text() == "No matches":
                press(window, Gdk.KEY_Escape)
                if window.get_focus() is view and not status.get_text():
                    steps.append("dismissed")
                    press(window, Gdk.KEY_Escape)
                    return True

        self.preview_until(check_page)
        self.assertEqual(steps, ["opened", "next", "previous", "wrapped", "saved", "retained", "dismissed"])

    @native
    def test_find_options_combine_and_survive_live_reload(self):
        self.page.write_text("<!doctype html><title>before</title>Alpha alpha alphabet xalpha xaLPHa")
        steps = []
        entry = status = case = starts = None

        def check_page(window, view):
            nonlocal entry, status, case, starts
            from gi.repository import Gdk, Gtk

            if view.is_loading():
                return False
            ctrl = Gdk.ModifierType.CONTROL_MASK
            stage = steps[-1] if steps else None
            if not stage and view.get_title() == "before":
                window.resize(680, 480)
                press(window, Gdk.KEY_f, ctrl)
                entry = window.get_focus()
                self.assertIsInstance(entry, Gtk.SearchEntry)
                row = entry.get_parent().get_children()
                case, starts = [c for c in row if isinstance(c, Gtk.ToggleButton)]
                status = next(c for c in row if isinstance(c, Gtk.Label))
                self.assertFalse(case.get_active() or starts.get_active())
                entry.set_text("alpha")
                steps.append("opened")
            elif stage == "opened" and status.get_text() == "5 matches":
                self.assertLess(window.get_size().width, 760)
                self.assertTrue(case.get_mapped() and starts.get_mapped())
                press(window, Gdk.KEY_i, ctrl)
                self.assertTrue(case.get_active())
                steps.append("case")
            elif stage == "case" and status.get_text() == "3 matches":
                press(window, Gdk.KEY_b, ctrl)
                self.assertTrue(starts.get_active())
                steps.append("starts")
            elif stage == "starts" and status.get_text() == "2 matches":
                self.page.write_text(
                    "<!doctype html><title>after</title>Alpha alpha alphabet xalpha xaLPHa alpha xalpha"
                )
                steps.append("saved")
            elif stage == "saved" and view.get_title() == "after" and status.get_text() == "3 matches":
                self.assertIs(window.get_focus(), entry)
                self.assertTrue(case.get_active() and starts.get_active())
                case.clicked()
                steps.append("clicked")
            elif stage == "clicked" and status.get_text() == "4 matches":
                starts.clicked()
                entry.set_text("absent")
                self.assertEqual(status.get_text(), "Searching…")
                entry.emit("activate")  # Do not wait for the delayed search signal.
                steps.append("edited")
            elif stage == "edited" and status.get_text() == "No matches":
                self.assertIs(window.get_focus(), entry)
                entry.set_text("")
                self.assertEqual(status.get_text(), "")
                steps.append("cleared")
                press(window, Gdk.KEY_Escape)
                press(window, Gdk.KEY_i, ctrl)
            elif stage == "cleared":
                self.assertIs(window.get_focus(), view)
                self.assertFalse(case.get_active())
                return True

        self.preview_until(check_page)
        self.assertEqual(steps, ["opened", "case", "starts", "saved", "clicked", "edited", "cleared"])

    @native
    def test_find_edits_during_save_gap_apply_only_to_the_recovered_page(self):
        css = self.root / "main.css"
        css.write_text("body { color: navy }")
        self.page.write_text(
            '<title>before</title><link rel="stylesheet" href="main.css">Alpha alpha xAlpha'
        )
        steps = []
        entry = status = case = starts = edited = None

        def check_page(window, view):
            nonlocal entry, status, case, starts, edited
            from gi.repository import Gdk, Gtk

            now = time.monotonic()
            if view.is_loading():
                return False
            stage = steps[-1] if steps else None
            if not stage and view.get_title() == "before":
                ctrl = Gdk.ModifierType.CONTROL_MASK
                press(window, Gdk.KEY_f, ctrl)
                entry = window.get_focus()
                row = entry.get_parent().get_children()
                status = next(c for c in row if isinstance(c, Gtk.Label))
                case, starts = [c for c in row if isinstance(c, Gtk.ToggleButton)]
                press(window, Gdk.KEY_i, ctrl)
                press(window, Gdk.KEY_b, ctrl)
                entry.set_text("Alpha")
                steps.append("opened")
            elif stage == "opened" and status.get_text() == "1 match":
                self.page.unlink()
                css.write_text("body { color: green }")
                press(window, Gdk.KEY_F5)
                steps.append("moved")
            elif stage == "moved" and window.get_titlebar().get_subtitle().startswith("Waiting"):
                if view.get_main_resource().get_response().get_status_code() != 404:
                    return False
                self.assertIs(window.get_focus(), entry)
                self.assertEqual(entry.get_text(), "Alpha")
                # "Local" also appears on the transient failure page.
                entry.set_text("Local")
                entry.emit("activate")
                edited = now
                steps.append("edited")
            elif stage == "edited" and now - edited > 0.6:
                self.assertEqual(status.get_text(), "Waiting…")
                self.page.write_text("<title>after</title>Local local Locally xLocal")
                steps.append("restored")
            elif stage == "restored" and view.get_title() == "after" and status.get_text() == "2 matches":
                self.assertIs(window.get_focus(), entry)
                self.assertEqual(entry.get_text(), "Local")
                self.assertTrue(case.get_active() and starts.get_active())
                steps.append("recounted")
                return True

        self.preview_until(check_page)
        self.assertEqual(steps, ["opened", "moved", "edited", "restored", "recounted"])

    @native
    def test_find_shortcuts_focus_navigation_and_live_recount(self):
        source = (
            '<!doctype html><title>top</title><body>章节 A Sample'
            '<div style="height:3000px"></div>章节 b sample'
            '<script>addEventListener("scroll", () => document.title = scrollY > 500 ? "end" : "top")</script>'
        )
        self.page.write_text(source)
        (self.root / "next.html").write_text("<title>next</title>")
        stage = 0
        status = case = None

        def check_page(window, view):
            nonlocal stage, status, case
            from gi.repository import Gdk, Gtk

            def key(symbol, modifiers=0):
                event = Gdk.Event.new(Gdk.EventType.KEY_PRESS)
                event.keyval, event.state = symbol, modifiers
                self.assertTrue(window.emit("key-press-event", event))

            title = view.get_title()
            count = status.get_text() if status else ""
            if stage == 0 and title == "top" and not view.is_loading():
                key(Gdk.KEY_f, Gdk.ModifierType.CONTROL_MASK)
                entry = window.get_focus()
                self.assertIsInstance(entry, Gtk.SearchEntry)
                row = entry.get_parent().get_children()
                status = next(w for w in row if isinstance(w, Gtk.Label))
                case = next(w for w in row if isinstance(w, Gtk.ToggleButton))
                # Exercise GTK's real entry truncation, including F3
                # restoring the rejected term after the bar closes.
                entry.set_text("章节" * 512 + "missing suffix")
                self.assertEqual(len(entry.get_text()), 1025)
                self.assertEqual(status.get_text(), "Max 1024 chars")
                key(Gdk.KEY_Escape)
                key(Gdk.KEY_F3)
                self.assertEqual(status.get_text(), "Max 1024 chars")
                self.assertFalse(view.get_find_controller().get_search_text())
                entry.set_text("absent")
            elif stage == 1 and count == "No matches":
                window.get_focus().set_text("章节")
            elif stage == 2 and count == "2 matches":
                key(Gdk.KEY_F3)
            elif stage == 3 and title == "end":
                self.assertEqual(count, "2 matches")
                key(Gdk.KEY_F3, Gdk.ModifierType.SHIFT_MASK)
            elif stage == 4 and title == "top":
                key(Gdk.KEY_F3)
            elif stage == 5 and title == "end":
                self.page.write_text(source + " 章节 c")
            elif stage == 6 and title == "end" and count == "3 matches":
                key(Gdk.KEY_Escape)
                self.assertIs(window.get_focus(), view)
                key(Gdk.KEY_F3)
                self.assertEqual(window.get_focus().get_text(), "章节")
            elif stage == 7 and title == "top" and count == "3 matches":
                press(window, Gdk.KEY_Return, Gdk.ModifierType.SHIFT_MASK, window.get_focus())
            elif stage == 8 and title == "end":
                # Change terms before WebKit can deliver the first reply.
                entry = window.get_focus()
                entry.set_text("absent")
                key(Gdk.KEY_F3)
                entry.set_text("sample")
                key(Gdk.KEY_F3)
            elif stage == 9 and count == "2 matches":
                case.set_active(True)
            elif stage == 10 and count == "1 match":
                key(Gdk.KEY_Escape)
                key(Gdk.KEY_F3)
                self.assertTrue(case.get_active())
            elif stage == 11 and count == "1 match":
                view.load_uri(viewer.ORIGIN + "next.html")
            elif stage == 12 and title == "next":
                key(Gdk.KEY_f, Gdk.ModifierType.CONTROL_MASK)
                self.assertEqual(window.get_focus().get_text(), "")
                self.assertFalse(case.get_active())
                key(Gdk.KEY_Escape)
                key(Gdk.KEY_Escape)
                return True
            else:
                return False
            stage += 1

        self.preview_until(check_page, interval=80)
        self.assertEqual(stage, 12)

    @native
    def test_find_steps_refresh_script_rendered_matches_without_reloading(self):
        # Only the fixture observes the native selection, so the assertions
        # check both the actual destination and the independently counted total.
        self.page.write_text("""<!doctype html><title>ready</title><main></main><script>
            function update(n) {
                document.querySelector("main").innerHTML = Array.from({length: n},
                    (_, i) => '<div id="hit' + i + '">needle</div>').join("");
                document.title = "ready" + n;
            }
            document.addEventListener("selectionchange", () => {
                const selection = getSelection();
                if (selection.toString() === "needle")
                    document.title = selection.anchorNode.parentElement.id;
            });
        </script>""")
        status = None
        stage = 0

        def check_page(window, view):
            nonlocal status, stage
            from gi.repository import Gdk, Gtk

            def key(symbol=Gdk.KEY_F3, modifiers=0):
                event = Gdk.Event.new(Gdk.EventType.KEY_PRESS)
                event.keyval, event.state = symbol, modifiers
                window.emit("key-press-event", event)

            title = view.get_title()
            count = status.get_text() if status else ""
            if stage == 0 and title == "ready" and not view.is_loading():
                key(Gdk.KEY_f, Gdk.ModifierType.CONTROL_MASK)
                entry = window.get_focus()
                status = next(w for w in entry.get_parent().get_children() if isinstance(w, Gtk.Label))
                entry.set_text("needle")
            elif stage == 1 and count == "No matches":
                view.evaluate_javascript("update(3)", -1, None, None, None, None)
            elif stage == 2 and title == "ready3":
                key()
            elif stage == 3 and title == "hit0" and count == "3 matches":
                key(modifiers=Gdk.ModifierType.SHIFT_MASK)
            elif stage == 4 and title == "hit2" and count == "3 matches":
                key()
            elif stage == 5 and title == "hit0" and count == "3 matches":
                view.evaluate_javascript("update(0)", -1, None, None, None, None)
            elif stage == 6 and title == "ready0":
                key()
            elif stage == 7 and count == "No matches":
                stage += 1
                return True
            else:
                return False
            stage += 1

        self.preview_until(check_page, interval=75)
        self.assertEqual(stage, 8)

    @native
    def test_live_finishes_rendering_before_reloading_the_latest_save(self):
        import gi
        gi.require_version("WebKit2", "4.1")
        from gi.repository import WebKit2

        (self.root / "gate.js").write_text("document.title = 'released'")
        source = '<!doctype html><body style="height:4000px"><script>history.scrollRestoration = "manual";'
        self.page.write_text(
            source + 'scrollTo(0, 900); document.title = "reading/" + scrollY;'
            '</script><script src="gate.js"></script>'
        )

        # Hold a real local subresource open while the HTML is already
        # readable. Both edits are spaced beyond the normal debounce.
        finish = WebKit2.URISchemeRequest.finish_with_response
        held, events, saves, seen = [], [], [], []

        def respond(request, response):
            if request.get_uri() == viewer.ORIGIN + "gate.js":
                held.append((request, response))
            else:
                finish(request, response)

        def check_page(window, view):
            now, title = time.monotonic(), view.get_title()
            if not saves and held and title == "reading/900" and view.is_loading():
                view.connect("load-changed", lambda _, event: events.append(event))
                self.page.write_text("<title>intermediate</title>")
                saves.append(now)
            elif len(saves) == 1 and now - saves[-1] > 0.65:
                self.page.write_text(
                    source + 'setTimeout(() => document.title = "latest/" + scrollY, 450);</script>'
                )
                saves.append(now)
            elif len(saves) == 2 and held and now - saves[-1] > 0.65:
                finish(*held.pop())
            elif title and title.startswith("latest/"):
                seen.append(title)
            return bool(seen)

        with patch.object(WebKit2.URISchemeRequest, "finish_with_response", respond):
            self.preview_until(check_page, interval=50)
        self.assertEqual(events.count(WebKit2.LoadEvent.STARTED), 1)
        self.assertEqual(seen, ["latest/900"])

    @native
    def test_same_document_reuses_monitors_with_many_stylesheets(self):
        import gi
        gi.require_version("WebKit2", "4.1")
        from gi.repository import Gio, WebKit2

        styles = [f"theme-{i}.css" for i in range(63)]
        for i, name in enumerate(styles):
            (self.root / name).write_text(f":root{{--theme-{i}:ready}}")
        tags = "".join(f'<link rel="stylesheet" href="{name}">' for name in styles)
        self.page.write_text("<!doctype html>" + tags + """<body><script>
            onload = () => {
                const style = getComputedStyle(document.documentElement);
                let ready = 0;
                for (let i = 0; i < document.styleSheets.length; ++i)
                    if (style.getPropertyValue("--theme-" + i).trim() === "ready") ++ready;
                document.title = "loaded-" + ready;
            };
        </script>""")
        monitor = Gio.File.monitor_file
        watched, finished = [], []
        requests = 0

        def watch(file, *args):
            watched.append(file.get_basename())
            return monitor(file, *args)

        def loaded(_view, event):
            if event == WebKit2.LoadEvent.FINISHED:
                finished.append(event)

        def check_page(window, view):
            nonlocal requests
            if (view.is_loading() or requests != len(finished)
                    or view.get_title() != f"loaded-{len(styles)}"):
                return False
            if not requests:
                view.connect("load-changed", loaded)
            if requests == 11:
                return True
            requests += 1
            view.reload_bypass_cache()

        with patch.object(Gio.File, "monitor_file", watch):
            self.preview_until(check_page)
        self.assertCountEqual(watched, [self.page.name, *styles])

    @native
    def test_live_recovers_after_reloading_without_a_stylesheet_or_page(self):
        css = self.root / "theme.css"
        css.write_text("body { color: rgb(1, 2, 3) }")
        source = (
            '<!doctype html><style>body { color: black }</style>'
            '<link rel="stylesheet" href="theme.css?v=1">'
            '<body style="height:4000px"><script>'
            'history.scrollRestoration = "manual";'
            'const color = getComputedStyle(document.body).color;'
            'if (color === "rgb(1, 2, 3)") scrollTo(0, 900);'
            'setTimeout(() => document.title = color + "/" + scrollY, 450);'
            '</script></body>'
        )
        self.page.write_text(source)
        seen = []

        def check_page(window, view):
            from gi.repository import Gdk
            title = view.get_title()
            if not seen and title == "rgb(1, 2, 3)/900":
                seen.append("initial")
                css.unlink()
                self.page.write_text(source)
            elif len(seen) == 1 and title == "rgb(0, 0, 0)/900":
                seen.append("missing style")
                css.write_text("body { color: rgb(4, 5, 6) }")
            elif len(seen) == 2 and title == "rgb(4, 5, 6)/900":
                seen.append("new style")
                self.page.unlink()
                css.write_text("body { color: rgb(7, 8, 9) }")
                press(window, Gdk.KEY_F5)
            elif len(seen) == 3 and not view.is_loading():
                response = view.get_main_resource().get_response()
                if response and response.get_status_code() == 404:
                    seen.append("missing page")
                    # A staged rebuild may restore the page first and
                    # publish its old assets only after the next load.
                    css.unlink()
                    self.page.write_text(source)
            elif len(seen) == 4 and title == "rgb(0, 0, 0)/900":
                seen.append("page before style")
                temp = css.with_suffix(".tmp")
                temp.write_text("body { color: rgb(7, 8, 9) }")
                temp.replace(css)
            elif len(seen) == 5 and title == "rgb(7, 8, 9)/900":
                seen.append("complete")
            return len(seen) == 6

        self.preview_until(check_page)
        self.assertEqual(seen, [
            "initial", "missing style", "new style", "missing page", "page before style", "complete",
        ])

    @native
    def test_live_updates_keep_scroll_and_follow_atomic_saves(self):
        css = self.root / "theme.css"
        css.write_text("body { color: rgb(1, 2, 3) }")
        self.page.write_text(
            '<!doctype html><link rel="stylesheet" href="theme.css?v=1">'
            '<body style="height:4000px"><script>'
            'const color = getComputedStyle(document.body).color;'
            'if (color === "rgb(1, 2, 3)") scrollTo(0, 900);'
            'setTimeout(() => document.title = color + "/" + scrollY, 450);'
            '</script></body>'
        )
        titles = []
        saved = 0

        def check_page(window, view):
            nonlocal saved
            from gi.repository import Gtk
            title = view.get_title()
            if title and title.startswith("rgb(") and title not in titles:
                titles.append(title)
            if not saved and title == "rgb(1, 2, 3)/900":
                for button in window.get_titlebar().get_children():
                    if isinstance(button, Gtk.ToggleButton) and button.get_label() == "Live":
                        self.assertTrue(button.get_active())
                        saved = 1
                        temp = css.with_suffix(".tmp")
                        temp.write_text("body { color: rgb(11, 22, 33) }")
                        temp.replace(css)
            if saved == 1 and title == "rgb(11, 22, 33)/900":
                saved = 2
                self.page.write_text(self.page.read_text().replace(
                    "const color = getComputedStyle(document.body).color;",
                    "const color = 'rgb(7, 8, 9)';"
                ))
            return len(titles) == 3

        self.preview_until(check_page)
        self.assertEqual(titles, ["rgb(1, 2, 3)/900", "rgb(11, 22, 33)/900", "rgb(7, 8, 9)/900"])

    @native
    def test_reading_anchor_survives_insertions_above_it_and_live_can_pause(self):
        def write_page(height):
            self.page.write_text(
                '<!doctype html><body style="margin:0">'
                f'<div style="height:{height}px"></div>'
                '<section id="章节 &quot;A&quot;" style="height:3000px">Reading</section>'
                '<script>history.scrollRestoration = "manual";'
                f'const height = {height};'
                'if (height === 800) scrollTo(0, 900);'
                'setTimeout(() => document.title = height + "/" + scrollY, 450);'
                '</script></body>'
            )

        write_page(800)
        titles = []
        paused = None

        def check_page(window, view):
            nonlocal paused
            from gi.repository import Gtk
            title = view.get_title()
            if title and title[:1].isdigit() and title not in titles:
                titles.append(title)
                if title == "800/900":
                    write_page(1100)
                elif title == "1100/1200":
                    for button in window.get_titlebar().get_children():
                        if isinstance(button, Gtk.ToggleButton) and button.get_label() == "Live":
                            button.set_active(False)
                            paused = time.monotonic()
                            write_page(1400)
            return paused and time.monotonic() - paused > 1.4

        self.preview_until(check_page)
        self.assertIsNotNone(paused, titles)
        self.assertEqual(titles, ["800/900", "1100/1200"])

    @native
    def test_webkit_renders_local_styles_scripts_and_utf8(self):
        # Deliberately omit charset. The external script must see both the
        # original UTF-8 title and a style supplied by the custom URI scheme.
        self.page.write_text(
            '<!doctype html><title>测试</title><link rel="stylesheet" href="chart.css">'
            '<body><script src="chart.js"></script>', encoding="utf-8"
        )
        (self.root / "chart.css").write_text("body { color: rgb(15, 66, 88) }")
        (self.root / "chart.js").write_text(
            "document.title += getComputedStyle(document.body).color"
        )
        expected = "测试rgb(15, 66, 88)"
        titles = []

        def check_page(window, view):
            titles.append(view.get_title())
            return titles[-1] == expected

        self.preview_until(check_page)
        self.assertIn(expected, titles)


if __name__ == "__main__":
    unittest.main()
