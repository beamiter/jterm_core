#!/usr/bin/env python3
"""Real SimpleMotion hint selection, cancellation and native-paint recovery."""

import unittest

import test_vimrc_workbench as harness

MOTION = harness.PLUGIN_ROOT / "simplemotion"
AVAILABLE = harness.AVAILABLE and (MOTION / "plugin/simplemotion.vim").is_file()


@unittest.skipUnless(AVAILABLE, "Needs Vim, vimrc and real SimpleMotion/Simple plugin checkouts")
class SimpleMotionTests(unittest.TestCase):
    setUp = harness.VimrcWorkbenchTests.setUp
    tearDown = harness.VimrcWorkbenchTests.tearDown
    capture = harness.VimrcWorkbenchTests.capture

    def test_hint_selection_and_cancel_keep_one_editor_and_resume_native_input(self):
        editor = harness.VimrcWorkbenchTests.editor(
            self,
            plugins=harness.PLUGINS + ("simplemotion",),
            extra_setup="let g:simplemotion_keys = 'asdf'\n"
                        "nnoremap <F7> <Cmd>call simplemotion#Jump('down')<CR>\n",
        )
        editor.ex("call setline(1, ['first', 'second', 'third', 'fourth']) | normal! gg0")
        original = editor.snapshot()
        pid = editor.process.pid
        self.assertTrue(editor.gui_frame()["supported"])
        editor.keys(b"\x1b[18~")
        fallback = editor.wait(lambda message: message.get("event") == "render"
                               and not message.get("supported", False)
                               and "popup" in message.get("fallback_reason", ""))
        editor.keys("a")
        editor.wait(lambda message: message.get("event") == "render"
                    and message.get("supported", False)
                    and message.get("revision", 0) > fallback["revision"])
        selected = editor.snapshot()
        self.assertEqual(selected["line"], 2)
        self.assertEqual(selected["buffer"], original["buffer"])
        self.assertEqual(selected["window"], original["window"])
        self.assertEqual(editor.process.pid, pid)
        self.assertEqual(self.capture(editor, "len(popup_list())"), 0)

        editor.keys(b"\x1b[18~")
        fallback = editor.wait(lambda message: message.get("event") == "render"
                               and not message.get("supported", False)
                               and "popup" in message.get("fallback_reason", ""))
        editor.keys(b"\x1b")
        editor.wait(lambda message: message.get("event") == "render"
                    and message.get("supported", False)
                    and message.get("revision", 0) > fallback["revision"])
        self.assertEqual(editor.snapshot()["line"], 2)
        self.assertEqual(self.capture(editor, "len(popup_list())"), 0)
        editor.keys("A中文😀\x1b")
        editor.state_where(lambda state: state.get("mode") == "n"
                           and state.get("changedtick", 0) > selected["changedtick"])
        self.assertEqual(self.capture(editor, "getline(1, '$')"),
                         ["first", "second中文😀", "third", "fourth"])
        self.assertTrue(editor.gui_frame()["supported"])
        self.assertEqual(editor.process.pid, pid)
        self.assertIsNone(editor.process.poll())


if __name__ == "__main__":
    unittest.main()
