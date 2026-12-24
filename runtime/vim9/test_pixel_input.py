#!/usr/bin/env python3
"""Real Vim generation-checked precision scroll and source-pointer gestures."""
import json
import tempfile
import unittest
from pathlib import Path
from test_bridge import Editor, VIM


@unittest.skipUnless(VIM, 'Install Vim 9 for native pointer/scroll tests')
class PixelInputTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix='vim9-pixel-')
        self.editor = Editor(Path(self.directory.name), authenticate=False)
        e = self.editor
        e.send({'action': 'auth', 'token': e.token, 'protocol': 1, 'render_protocol': 3})
        e.wait(lambda m: m.get('event') == 'state')
        e.ex("call setline(1, map(range(1, 160), {_, n -> printf('%03d 界 é', n)}))")
        e.ex('set nowrap scrolloff=0 mouse=a')
        e.ex('normal! 30Gzt')

    def tearDown(self):
        self.editor.close()
        self.directory.cleanup()

    def window(self):
        frame = self.editor.gui_frame()
        self.assertTrue(frame['supported'], frame.get('fallback_reason'))
        return next(w for w in frame['windows'] if w['window'] == frame['window'])

    def source(self, window=None):
        w = self.window() if window is None else window
        return {key: w[key] for key in ('window', 'buffer', 'changedtick')}

    def pointer(self, phase, line, byte=0, gesture=1, ok=True, source=None):
        return self.editor.request('pointer', **(self.source() if source is None else source),
                                   phase=phase, gesture=gesture, line=line, byte_column=byte, ok=ok)

    def test_scroll_acknowledges_exact_request_and_keeps_focus(self):
        w = self.window()
        request = self.editor.request('scroll_view', **self.source(w), topline=w['topline'],
                                      leftcol=w['leftcol'], lines=1)
        after = self.window()
        self.assertEqual(after['topline'], w['topline'] + 1)
        self.assertEqual(after['scroll_ack'], request['id'])
        self.assertEqual(after['window'], w['window'])
        self.assertEqual(after['changedtick'], w['changedtick'])

    def test_sustained_scroll_orders_each_semantic_ack_before_its_response(self):
        e = self.editor
        e.ex('set number relativenumber cursorline scrolloff=5')
        w = self.window()
        original = w.copy()
        for lines in [1] * 16 + [-1] * 16:
            reply = e.request('scroll_view', **self.source(w),
                              topline=w['topline'], leftcol=w['leftcol'], lines=lines)
            frame = e.wait(lambda m: m.get('event') in ('render', 'render_delta')
                           and any(v.get('scroll_ack') == reply['id'] for v in m.get('windows', [])))
            self.assertTrue(frame['supported'], frame.get('fallback_reason'))
            self.assertLess(frame['seq'], reply['seq'])
            after = next(v for v in frame['windows'] if v['window'] == w['window'])
            self.assertEqual(after['topline'], w['topline'] + lines)
            self.assertEqual(after['changedtick'], original['changedtick'])
            w = after
        self.assertEqual(w['topline'], original['topline'])
        # A rejected stale request must flush its error and leave the next
        # valid transaction usable, rather than stranding a batched response.
        e.request('scroll_view', **self.source(w), topline=w['topline'] + 1,
                  leftcol=w['leftcol'], lines=1, ok=False)
        reply = e.request('scroll_view', **self.source(w), topline=w['topline'],
                          leftcol=w['leftcol'], lines=1)
        self.assertEqual(self.window()['scroll_ack'], reply['id'])

    def test_stale_scroll_does_not_move_a_repurposed_viewport(self):
        w = self.window()
        self.editor.ex('normal! 50Gzt')
        reply = self.editor.request('scroll_view', **self.source(w), topline=w['topline'],
                                    leftcol=w['leftcol'], lines=1, ok=False)
        self.assertEqual(reply['code'], 'viewport_changed')
        frame = self.editor.wait(lambda m: m.get('event') == 'render'
                                 and any(v.get('topline') == 50 for v in m.get('windows', [])))
        self.assertLess(frame['seq'], reply['seq'])
        self.assertEqual(self.window()['topline'], 50)

    def test_click_uses_source_bytes_even_after_a_scroll_acknowledgement(self):
        w = self.window()
        source = self.source(w)
        self.editor.request('scroll_view', **source, topline=w['topline'], leftcol=w['leftcol'], lines=2)
        self.pointer('press', 31, 4, source=source)
        self.pointer('release', 31, 4, source=source)
        state = self.editor.snapshot()
        self.assertEqual((state['line'], state['column'], state['mode']), (31, 5, 'n'))
        self.assertEqual(state['changedtick'], source['changedtick'])

    def test_drag_outside_view_keeps_visual_frame_before_each_ack(self):
        e = self.editor
        e.ex('set scrolloff=5')
        window = self.window()
        source = self.source(window)
        self.pointer('press', 40, source=source)
        for target in [window['botline'] + 1, window['botline'] + 4,
                       window['topline'] - 1, window['topline'] - 3]:
            e.messages.clear()
            reply = self.pointer('drag', target, byte=1, source=source)
            changes = [m for m in e.messages if m.get('event') in ('render', 'render_delta')]
            self.assertTrue(changes)
            for change in changes:
                self.assertTrue(change['supported'], change.get('fallback_reason'))
            frame = changes[-1]
            self.assertLess(frame['seq'], reply['seq'])
            self.assertEqual(frame['mode'], 'v')
            self.assertEqual(frame['cursor']['line'], target)
            self.assertTrue(frame['cursor']['visible'])
        self.pointer('release', target, byte=1, source=source)
        self.assertEqual(e.snapshot()['mode'], 'v')

    def test_pointer_burst_crosses_a_blank_line_in_wire_order(self):
        e = self.editor
        e.ex("call setline(61, '')")
        e.ex('normal! 60Gzz')
        source = self.source()
        # WebKit can deliver several phases before the first Vim reply.
        # One write also exercises nested channel callbacks during getchar(1).
        phases = [('press', 60, 4), ('drag', 61, 0), ('drag', 62, 4),
                  ('drag', 63, 4), ('release', 63, 4)]
        requests = [dict(id=e.next_id + i, action='pointer', gesture=17,
                         phase=phase, line=line, byte_column=byte, **source)
                    for i, (phase, line, byte) in enumerate(phases)]
        e.next_id += len(requests)
        e.connection.sendall(b''.join(json.dumps(r).encode() + b'\n' for r in requests))
        replies = [e.wait(lambda m: m.get('event') == 'response') for _ in requests]
        self.assertEqual([(r['id'], r['ok']) for r in replies],
                         [(r['id'], True) for r in requests], replies)
        state = e.snapshot()
        self.assertEqual((state['mode'], state['line'], state['column']), ('v', 63, 5))
        self.assertEqual(state['changedtick'], source['changedtick'])
        # A late move after release must not extend that selection.
        self.pointer('drag', 64, byte=4, gesture=17, source=source, ok=False)
        # Check the actual Visual anchor and the empty row, not just the caret.
        e.keys('y')
        e.state_where(lambda s: s['mode'] == 'n')
        e.ex("call writefile(getreg('\"', 1, 1), 'pixel-burst.txt')")
        self.assertEqual((Path(self.directory.name) / 'pixel-burst.txt').read_text().splitlines(),
                         ['界 é', '', '062 界 é', '063 界'])

    def test_drag_is_real_vim_visual_selection_and_yank_keeps_unicode(self):
        source = self.source()
        self.pointer('press', 31, 0, source=source)
        self.pointer('drag', 31, 4, source=source)
        self.pointer('release', 31, 4, source=source)
        self.assertEqual(self.editor.snapshot()['mode'], 'v')
        self.editor.keys('y')
        self.editor.state_where(lambda s: s['mode'] == 'n')
        self.editor.ex("call writefile([getreg('\"')], 'pixel-yank.txt')")
        self.assertEqual((Path(self.directory.name) / 'pixel-yank.txt').read_text().strip(), '031 界')

    def test_edits_and_invalid_utf8_boundaries_fail_without_cursor_changes(self):
        source = self.source()
        self.pointer('press', 31, 5, source=source, ok=False)
        before = self.editor.snapshot()
        self.assertEqual(before['line'], 30)
        self.editor.ex("call setline(31, 'replacement')")
        self.pointer('press', 31, 0, source=source, ok=False)
        self.assertEqual(self.editor.snapshot()['line'], 30)

    def test_keyboard_interrupt_prevents_a_late_drag_from_reentering_visual(self):
        source = self.source()
        self.pointer('press', 31, 0, source=source)
        self.pointer('drag', 31, 4, source=source)
        self.editor.keys(b'\x1b')
        self.editor.state_where(lambda s: s['mode'] == 'n')
        self.pointer('drag', 32, 0, source=source, ok=False)
        self.assertEqual(self.editor.snapshot()['mode'], 'n')

    def test_custom_mappings_and_select_mode_keep_compatibility_ownership(self):
        self.assertTrue(self.window()['native_pointer'])
        self.editor.ex('nnoremap <LeftMouse> <Nop>')
        self.assertFalse(self.window()['native_pointer'])
        self.pointer('press', 31, 0, ok=False)
        self.editor.ex('nunmap <LeftMouse>')
        self.editor.ex('set selectmode=mouse')
        self.assertFalse(self.window()['native_pointer'])

    def test_scroll_capability_does_not_depend_on_mouse_or_virtualedit_options(self):
        e = self.editor
        for options in ('virtualedit=block', 'virtualedit=all', 'mouse=',
                        'mouse=a selectmode=mouse'):
            with self.subTest(options=options):
                e.ex('set ' + options)
                w = self.window()
                self.assertTrue(w['native_scroll'])
                reply = e.request('scroll_view', **self.source(w),
                                  topline=w['topline'], leftcol=w['leftcol'], lines=1)
                after = self.window()
                self.assertEqual(after['topline'], w['topline'] + 1)
                self.assertEqual(after['scroll_ack'], reply['id'])
                self.assertEqual(after['changedtick'], w['changedtick'])
        e.ex('nnoremap <LeftMouse> <Nop>')
        w = self.window()
        self.assertFalse(w['native_pointer'])
        self.assertTrue(w['native_scroll'])

    def test_block_virtualedit_keeps_exact_normal_and_characterwise_pointer_targets(self):
        self.editor.ex('set virtualedit=block')
        self.assertTrue(self.window()['native_pointer'])
        self.pointer('press', 31, 0)
        self.pointer('drag', 31, 4)
        self.pointer('release', 31, 4)
        self.assertEqual(self.editor.snapshot()['mode'], 'v')
        self.assertTrue(self.window()['native_pointer'])
        self.editor.keys('y')
        self.editor.state_where(lambda s: s['mode'] == 'n')
        self.editor.ex("call writefile([getreg('\"')], 'pixel-block-yank.txt')")
        self.assertEqual((Path(self.directory.name) / 'pixel-block-yank.txt').read_text().strip(), '031 界')

    def test_insert_mode_source_scroll_acknowledges_without_interrupting_unicode_input(self):
        e = self.editor
        e.keys('i')
        e.state_where(lambda s: s['mode'] == 'i')
        w = self.window()
        self.assertFalse(w['native_pointer'])
        self.assertTrue(w['native_scroll'])
        reply = e.request('scroll_view', **self.source(w), topline=w['topline'],
                          leftcol=w['leftcol'], lines=1)
        after = self.window()
        self.assertEqual(after['topline'], w['topline'] + 1)
        self.assertEqual(after['scroll_ack'], reply['id'])
        self.assertEqual(after['changedtick'], w['changedtick'])
        self.assertEqual(e.snapshot()['mode'], 'i')
        # Observe later callback/redraw cycles as well as the immediate ack.
        # The cursor starts on the top row, so Vim must keep its scrolled view
        # when Insert's next redraw checks that the cursor remains visible.
        for _ in range(5):
            e.pump(0.04)
        self.assertEqual(self.window()['topline'], w['topline'] + 1)
        self.assertEqual(e.snapshot()['mode'], 'i')
        e.keys('丝滑')
        e.keys(b'\x1b')
        e.state_where(lambda s: s['mode'] == 'n')
        e.request('save')
        self.assertIn('丝滑', e.file.read_text(encoding='utf-8'))

    def test_visual_mode_does_not_admit_source_scroll(self):
        e = self.editor
        e.keys('v')
        e.state_where(lambda s: s['mode'] == 'v')
        w = self.window()
        self.assertFalse(w['native_scroll'])
        e.request('scroll_view', **self.source(w), topline=w['topline'],
                  leftcol=w['leftcol'], lines=1, ok=False)

    def test_visible_empty_lines_and_eol_have_explicit_byte_lengths(self):
        self.editor.ex("call setline(31, '')")
        w = self.window()
        self.assertEqual(w['line_lengths'][1], 0)
        self.assertEqual(len(w['line_lengths']), w['botline'] - w['topline'] + 1)
        self.pointer('press', 31)
        self.pointer('release', 31)
        self.assertEqual(self.editor.snapshot()['column'], 1)

    def test_releasing_at_the_same_eol_does_not_accidentally_start_visual(self):
        source = self.source()
        length = len('031 界 é'.encode())
        self.pointer('press', 31, length, source=source)
        self.pointer('release', 31, length, source=source)
        self.assertEqual(self.editor.snapshot()['mode'], 'n')

    def test_drag_cannot_cross_into_another_split(self):
        self.editor.ex('vsplit')
        frame = self.editor.gui_frame()
        current = next(w for w in frame['windows'] if w['window'] == frame['window'])
        other = next(w for w in frame['windows'] if w['window'] != frame['window'])
        self.pointer('press', 31, source=self.source(current))
        self.pointer('drag', 32, source=self.source(other), ok=False)
        self.assertEqual(self.editor.gui_frame()['window'], current['window'])


if __name__ == '__main__':
    unittest.main()
