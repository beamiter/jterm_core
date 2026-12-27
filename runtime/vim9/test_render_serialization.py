#!/usr/bin/env python3
"""Real-Vim wire checks for reuse of already serialized native paint objects."""

import fcntl
import json
import os
from pathlib import Path
import signal
import struct
import tempfile
import termios
import unittest
from unittest.mock import patch

import test_bridge
from test_bridge import Editor, VIM


@unittest.skipUnless(VIM, "Install Vim 9 for native paint wire tests")
class RenderSerializationTests(unittest.TestCase):
    def test_large_paint_drops_margins_then_falls_back_and_recovers(self):
        with tempfile.TemporaryDirectory() as directory:
            editor = Editor(Path(directory), authenticate=False)
            try:
                editor.send({"action": "auth", "token": editor.token,
                             "protocol": 1, "render_protocol": 9})
                editor.wait(lambda m: m.get("event") == "state")
                editor.ex("set nowrap nonumber norelativenumber cursorline cursorlineopt=line")
                editor.ex("highlight CursorLine guibg=#124578")
                # Each accent has a dedicated paint run. The visible rows
                # fit the byte budget, while the extra 16 rows do not.
                editor.ex("call setline(1,map(range(1,180), {_, n -> "
                          "printf('%03d ', n) .. repeat('é', 89)}))")
                editor.ex("normal! 40Gzt")
                frame = editor.gui_frame()
                self.assertTrue(frame["supported"])
                self.assertEqual(frame["windows"][0]["overscan"], [])
                accents = [run for run in frame["runs"] if run["text"] == "é"]
                self.assertEqual(len(accents), 89 * frame["view"]["rows"])
                initial = frame
                for key, changed in (("l", []), ("j", [0, 1])):
                    previous = frame
                    editor.keys(key)
                    frame = editor.wait(lambda m: m.get("event") in ("render", "render_delta")
                                        and m["revision"] > previous["revision"])
                    self.assertEqual(frame["event"], "render_delta")
                    self.assertEqual(frame["base_revision"], previous["revision"])
                    self.assertEqual([row["row"] for row in frame["row_updates"]], changed)
                    self.assertEqual(frame["windows"][0]["overscan"], [])

                # Resize the actual PTY through the same three byte budgets.
                # A read-only channel request also wakes Vim builds that defer
                # SIGWINCH handling while waiting for input.
                for rows, supported, margins in ((46, False, 0), (16, True, 16), (30, True, 0)):
                    previous = frame
                    fcntl.ioctl(editor.master, termios.TIOCSWINSZ,
                                struct.pack("HHHH", rows, 120, 0, 0))
                    os.kill(editor.process.pid, signal.SIGWINCH)
                    editor.request("snapshot")
                    frame = editor.wait(lambda m: m.get("event") == "render"
                                        and m["revision"] > previous["revision"]
                                        and m["rows"] == rows)
                    for field in ("buffer", "window", "mode", "changedtick", "columns"):
                        self.assertEqual(frame[field], initial[field])
                    self.assertEqual(frame["supported"], supported)
                    self.assertEqual(len(frame["windows"][0]["overscan"]), margins)
                    if supported:
                        self.assertEqual(sum(run["text"] == "é" for run in frame["runs"]),
                                         89 * frame["view"]["rows"])
                    else:
                        self.assertIn("frame budget", frame["fallback_reason"])
                        self.assertEqual(frame["runs"], [])

                editor.ex("call setline(1, repeat([repeat('é', 119)], 180))")
                fallback = editor.gui_frame()
                self.assertFalse(fallback["supported"])
                self.assertIn("frame budget", fallback["fallback_reason"])
                self.assertEqual(fallback["runs"], [])
                editor.ex("call setline(1, repeat([repeat('é', 20)], 180))")
                restored = editor.gui_frame()
                self.assertTrue(restored["supported"])
                self.assertGreater(restored["revision"], fallback["revision"])
                self.assertEqual(len(restored["windows"][0]["overscan"]), 16)
                self.assertEqual([(r["row"], r["byte_start"]) for r in restored["runs"]
                                  if r["text"] == "é"],
                                 [(row, column * 2) for row in range(restored["view"]["rows"])
                                  for column in range(20)])
            finally:
                editor.close()

    def test_full_delta_fallback_and_batched_scroll_have_one_ordered_envelope(self):
        decode = json.loads
        text = 'quotes " \\ closing } 中文é😀 "protocol":9,"seq":99,"revision":88'
        for protocol in (1, 2, 7):
            with self.subTest(protocol=protocol), tempfile.TemporaryDirectory() as directory:
                received = []

                def unique_object(pairs):
                    result = {}
                    for key, value in pairs:
                        self.assertNotIn(key, result, f"Duplicate JSON field: {key}")
                        result[key] = value
                    return result

                def strict_decode(value):
                    message = decode(value, object_pairs_hook=unique_object)
                    received.append(message)
                    return message

                with patch.object(test_bridge.json, "loads", strict_decode):
                    editor = Editor(Path(directory), authenticate=False)
                    try:
                        editor.send({"action": "auth", "token": editor.token,
                                     "protocol": 1, "render_protocol": protocol})
                        editor.wait(lambda m: m.get("event") == "state")
                        editor.file.write_text((text + "\n") * 100, encoding="utf-8")
                        editor.ex("edit! | set nonumber norelativenumber nocursorline")
                        first = editor.gui_frame()
                        self.assertTrue(first["supported"], first.get("fallback_reason"))
                        self.assertEqual("".join(run["text"] for run in first["runs"]
                                                 if run["line"] == 1), text)
                        editor.keys("l")
                        moved = editor.wait(lambda m: m.get("event") in ("render", "render_delta")
                                            and m["revision"] > first["revision"])
                        self.assertEqual(moved["event"], "render" if protocol == 1 else "render_delta")
                        if protocol >= 2:
                            self.assertEqual(moved["base_revision"], first["revision"])
                            self.assertEqual(moved["row_updates"], [])
                        editor.ex("set spell")
                        fallback = editor.gui_frame()
                        self.assertFalse(fallback["supported"])
                        self.assertIn("compatibility", fallback["fallback_reason"].lower())
                        editor.ex("set nospell")
                        restored = editor.gui_frame()
                        self.assertTrue(restored["supported"])
                        self.assertGreater(restored["revision"], fallback["revision"])
                        if protocol >= 3:
                            window = restored["windows"][0]
                            response = editor.request("scroll_view", lines=1, **{
                                key: window[key] for key in
                                ("window", "buffer", "changedtick", "topline", "leftcol")})
                            acknowledged = editor.wait(lambda m:
                                m.get("event") in ("render", "render_delta")
                                and any(w.get("scroll_ack") == response["id"]
                                        for w in m.get("windows", [])))
                            self.assertLess(acknowledged["seq"], response["seq"])
                        editor.request("save")
                        self.assertEqual(editor.file.read_text(encoding="utf-8"), (text + "\n") * 100)
                    finally:
                        editor.close()
                sequences = [message["seq"] for message in received]
                self.assertEqual(sequences, sorted(set(sequences)))
                self.assertTrue(all(message["protocol"] == 1 for message in received))


if __name__ == "__main__":
    unittest.main(verbosity=2)
