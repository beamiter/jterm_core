#!/usr/bin/env python3
"""Real Vim startup input, served by the locked production terminal engine.

Build crates/jterm_engine's vim9_terminal_peer example and set
VIM9_TEST_TERMINAL_PEER to it. VIM9_TEST_VIM selects the actual Vim executable.
The peer applies the existing Frost/Ember DA policy and a fixed test palette;
all XTGETTCAP parsing and key/color capability replies use production code.
"""
import ctypes
import ctypes.util
import errno
import json
import os
import re
import struct
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

from test_bridge import VIM, Editor

PEER = os.environ.get('VIM9_TEST_TERMINAL_PEER')
VIMRC = r'''
let g:startup_safe = 0
augroup StartupInputFixture
  autocmd!
  autocmd SafeState,SafeStateAgain * let g:startup_safe += 1
  autocmd User JTermVim9Disconnected call writefile([string(len(filter(timer_info(), 'string(v:val.callback) =~ "WakeStalledInput"')))], 'disconnected-workers')
augroup END
function! StartupInputSample(timer)
  if filereadable('profile-dump')
    call delete('profile-dump')
    profile dump
  endif
  call writefile([json_encode({'workers': len(filter(timer_info(), 'string(v:val.callback) =~ "WakeStalledInput"')), 'mode': mode(1), 'busy': state('moaSw'), 'count': v:count, 'column': col('.'), 'safe': g:startup_safe})], 'sample.tmp')
  call rename('sample.tmp', 'sample.json')
endfunction
call timer_start(40, function('StartupInputSample'), {'repeat': -1})
'''


class CloseWrites:
    """Count actual close-write events, independently of Vim autocmd nesting."""
    def __init__(self, root, name):
        self.libc = ctypes.CDLL(ctypes.util.find_library('c'), use_errno=True)
        self.fd = self.libc.inotify_init1(os.O_NONBLOCK | os.O_CLOEXEC)
        if self.fd < 0:
            raise OSError(ctypes.get_errno(), 'inotify_init1')
        if self.libc.inotify_add_watch(self.fd, os.fsencode(root), 8) < 0:
            raise OSError(ctypes.get_errno(), 'inotify_add_watch')
        self.name = os.fsencode(name)
        self.count = 0

    def read(self):
        while True:
            try:
                data = os.read(self.fd, 65536)
            except BlockingIOError:
                return self.count
            offset = 0
            while offset < len(data):
                _, mask, _, length = struct.unpack_from('iIII', data, offset)
                name = data[offset + 16:offset + 16 + length].split(b'\0')[0]
                if mask & 8 and name == self.name:
                    self.count += 1
                offset += 16 + length

    def close(self):
        os.close(self.fd)


class TerminalEditor(Editor):
    def __init__(self, root, hold_negotiation=False):
        self.hold_negotiation = hold_negotiation
        self.held_reply = bytearray()
        self.write_events = None
        self.peer = subprocess.Popen([PEER], stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, text=True)
        self.replies = bytearray()
        self.output = bytearray()
        self.last_reply = time.monotonic()
        super().__init__(root, vimrc_extra=VIMRC, extra_env={
            'COLORTERM': 'truecolor', 'VTE_VERSION': '7802', 'TERM_PROGRAM': 'frost'})
        self.write_events = CloseWrites(root, self.file.name)
        self.request('set_render', enabled=True)

    def drain_screen(self):
        while True:
            try:
                part = os.read(self.master, 65536)
                if not part:
                    break
                self.screen.extend(part)
                self.screen = self.screen[-65536:]
                self.output.extend(part)
                self.peer.stdin.write(part.hex() + '\n')
                self.peer.stdin.flush()
                reply = bytes.fromhex(self.peer.stdout.readline().strip())
                if self.hold_negotiation:
                    for marker in re.findall(br'\x1bP[01]\+r[^\x1b]*\x1b\\', reply):
                        self.held_reply.extend(marker)
                        reply = reply.replace(marker, b'', 1)
                if reply:
                    self.replies.extend(reply)
                    self.last_reply = time.monotonic()
                    written = os.write(self.master, reply)
                    assert written == len(reply), 'terminal reply must be complete'
            except OSError as error:
                if error.errno in (errno.EIO, errno.EAGAIN, errno.EBADF):
                    break
                raise

    def release_negotiation(self):
        self.hold_negotiation = False
        if self.held_reply:
            written = os.write(self.master, self.held_reply)
            self.last_reply = time.monotonic()
            if written != len(self.held_reply):
                raise AssertionError('Held terminal replies must be complete')
            self.held_reply.clear()

    def sample(self):
        try:
            return json.loads((self.root / 'sample.json').read_text())
        except (FileNotFoundError, json.JSONDecodeError):
            return {}

    def until(self, predicate, timeout=8):
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            self.pump(.005)
            if predicate():
                return
        raise AssertionError(f'Input did not settle: {self.sample()}')

    def settled(self):
        self.until(lambda: self.sample().get('safe', 0) > 0
                   and self.sample().get('busy') == ''
                   and self.sample().get('mode') == 'n'
                   and time.monotonic() - self.last_reply > .5
                   and len(re.findall(br'\x1bP\+q[^\x1b]*\x1b\\', self.output)) >= 37)

    def close(self):
        try:
            super().close()
        finally:
            if self.write_events is not None:
                self.write_events.close()
            self.peer.terminate()
            self.peer.wait(timeout=3)
            self.peer.stdin.close()
            self.peer.stdout.close()


@unittest.skipUnless(VIM and PEER and sys.platform.startswith('linux'), 'Build vim9_terminal_peer and set VIM9_TEST_TERMINAL_PEER')
class StartupInputTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix='vim9-startup-input-')
        self.root = Path(self.directory.name)
        self.editors = []

    def editor(self, **kwargs):
        root = self.root / str(len(self.editors))
        root.mkdir()
        editor = TerminalEditor(root, **kwargs)
        self.editors.append(editor)
        return editor

    def tearDown(self):
        for editor in self.editors:
            editor.close()
        self.directory.cleanup()

    def test_immediate_escape_dirty_quit_and_later_queued_save(self):
        for _ in range(4):
            with self.subTest(repetition=_):
                editor = self.editor(hold_negotiation=True)
                editor.until(lambda editor=editor: bool(editor.held_reply))
                editor.keys(b'0inative \x1b')
                editor.state_where(lambda state: state['modified'] and state['mode'] == 'n')
                editor.release_negotiation()
                # The last XTGETTCAP query can be visible while Vim is still
                # decoding its reply. A quit at that point can legitimately
                # hit the busy guard before :qall gets to check dirty buffers.
                early = editor.request('quit', ok=False)
                self.assertRegex(early['error'], 'Vim is busy|E37')
                self.assertIsNone(editor.process.poll())
                editor.settled()
                reply = editor.request('quit', ok=False)
                self.assertIn('E37', reply['error'])
                self.assertIsNone(editor.process.poll())
                self.assertEqual(editor.file.read_text(), 'original line\nsecond line\n')
                editor.request('save_all')
                self.assertEqual(editor.file.read_text(), 'native original line\nsecond line\n')
                editor.until(lambda editor=editor: editor.write_events.read() == 1)
                editor.keys(b'0ilater \x1b')
                editor.request('save_all')
                self.assertEqual(editor.file.read_text(), 'later native original line\nsecond line\n')
                editor.until(lambda editor=editor: editor.write_events.read() == 2)
                end = time.monotonic() + .2
                while time.monotonic() < end:
                    editor.pump(.005)
                self.assertEqual(editor.write_events.read(), 2)

    def test_settled_idle_save_and_pending_count_find_macro(self):
        for keys, column, register in [('2', 3, None), ('f', 8, None), ('qaf', 8, 'fl\n')]:
            with self.subTest(keys=keys):
                editor = self.editor()
                editor.settled()
                editor.request('save_all')
                editor.keys(keys)
                editor.until(lambda editor=editor: editor.sample().get('busy') == 'S')
                reply = editor.request('save_all', ok=False)
                self.assertIn('Vim is busy', reply['error'])
                editor.until(lambda editor=editor: editor.sample().get('workers') == 0)
                self.assertEqual(editor.sample()['busy'], 'S')
                editor.snapshot()
                self.assertEqual(editor.sample()['workers'], 0)
                editor.keys('lq' if register else 'l')
                editor.state_where(lambda state, column=column: state['column'] == column)
                self.assertEqual(editor.file.read_text(), 'original line\nsecond line\n')
                if register:
                    editor.ex('call writefile([getreg("a")], "recorded-register")')
                    self.assertEqual((editor.root / 'recorded-register').read_text(), register)

    def test_idle_and_read_only_queries_have_zero_high_frequency_wakes(self):
        editor = self.editor()
        editor.settled()
        editor.ex('profile start input-wake.profile | profile func *WakeStalledInput*')
        editor.until(lambda editor=editor: editor.sample().get('workers') == 0)

        def calls():
            path = editor.root / 'input-wake.profile'
            previous = path.stat().st_mtime_ns if path.exists() else 0
            (editor.root / 'profile-dump').write_text('1')
            editor.until(lambda: path.exists() and path.stat().st_mtime_ns != previous)
            values = re.findall(r'Called (\d+) time', path.read_text())
            return int(values[-1]) if values else 0

        before = calls()
        for _ in range(10):
            editor.snapshot()
            editor.pump(.1)
            self.assertEqual(editor.sample()['workers'], 0)
        after = calls()
        self.assertEqual(after, before, (before, after))
        print(f'input-wake profile: setup_calls={before}, idle_query_calls={after - before}', flush=True)

    def test_graceful_close_stops_owned_wakeup_worker(self):
        editor = self.editor()
        editor.settled()
        editor.request('quit')
        editor.until(lambda: editor.process.poll() is not None)
        self.assertEqual((editor.root / 'disconnected-workers').read_text(), '0\n')

    def test_disconnect_stops_owned_wakeup_worker(self):
        editor = self.editor()
        editor.settled()
        editor.connection.close()
        editor.connection = None
        editor.until(lambda: (editor.root / 'disconnected-workers').exists()
                     and (editor.root / 'disconnected-workers').read_text() == '0\n')
        self.assertEqual((editor.root / 'disconnected-workers').read_text(), '0\n')
        self.assertIsNone(editor.process.poll())


if __name__ == '__main__':
    unittest.main(verbosity=2)
