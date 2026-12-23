#!/usr/bin/env python3
"""Cross-repository integration with JVide and real simple* plugins.

Use bundled_providers.py to isolate individual plugin entry points, or put
the legacy simple* checkouts alongside vimrc. VIM9_TEST_VIMRC selects the
configuration checkout and VIM9_TEST_SIMPLE_ROOT is the provider parent.
The test never installs plugins, starts a language server or contacts a remote
machine. SimpleCC's own deterministic daemon fixture supplies its replies;
the Vim configuration, plugin runtime, commands and authenticated bridge are
the real implementations. Run this optional suite from any working directory.
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import tempfile
import time
import unittest

from test_bridge import Editor, VIM
from capture_diagnostics import capture_failure_metadata


CHECKOUT_PARENT = Path(__file__).resolve().parents[3]
VIMRC_ROOT = Path(os.environ.get("VIM9_TEST_VIMRC", CHECKOUT_PARENT / "vimrc")).resolve()
BUNDLED = (VIMRC_ROOT / "runtime/plugin/simplecc.vim").is_file()
PLUGIN_ROOT = Path(os.environ.get("VIM9_TEST_SIMPLE_ROOT", CHECKOUT_PARENT)).resolve()
PLUGINS = ("simplecc", "simplegit", "simplewhichkey")
AVAILABLE = VIM and (VIMRC_ROOT / ".vimrc").is_file() and all(
    (PLUGIN_ROOT / name / "plugin" / f"{name}.vim").is_file() for name in PLUGINS
)


def vim_string(value: str | Path) -> str:
    return "'" + str(value).replace("'", "''") + "'"


@unittest.skipUnless(AVAILABLE, "Needs Vim 9.1 and sibling vimrc/simplecc/simplegit/simplewhichkey checkouts")
class VimrcWorkbenchTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="jterm-simple-integration-")
        self.root = Path(self.directory.name)
        self.home = self.root / "home"
        self.home.mkdir()
        self.editors: list[Editor] = []

    def tearDown(self):
        for editor in self.editors:
            editor.close()
        self.directory.cleanup()

    def editor(self, *, authenticate=True, start_cc=False, interaction_fixture=False,
               editor_class=Editor, extra_setup="", plugins=PLUGINS, extra_env=None):
        # Disable all automatic installation/update/network activity. Only the
        # selected checked-out plugin runtimes enter runtimepath. Existing user
        # configuration and caches are isolated by the child process's HOME.
        setup = [
            "let g:vimrc_skip_plugins = 1",
            "let g:vimrc_simpleplug_auto_bootstrap = 0",
            "let g:simpleplug_auto_install = 0",
            "let g:simplecc_auto_start = 0",
            "let g:simplecc_auto_complete = 0",
            "let g:simplecc_auto_restart = 0",
            "let g:simplegit_auto_enable = 0",
            "let g:simplegit_line_blame = 0",
            "let g:simplegit_watch = 0",
            "let g:simplewhichkey_delay = 5000",
            "let g:test_ready_count = 0",
            "let g:test_disconnect_count = 0",
        ]
        for name in plugins:
            setup.append("let &runtimepath = " + vim_string(PLUGIN_ROOT / name) + " .. ',' .. &runtimepath")
        setup.extend([
            "execute 'source ' .. fnameescape(" + vim_string(VIMRC_ROOT / ".vimrc") + ")",
            "set nomore",
            "augroup TestWorkbenchLifecycle",
            "autocmd!",
            "autocmd User JTermVim9Ready let g:test_ready_count += 1",
            "autocmd User JTermVim9Disconnected let g:test_disconnect_count += 1",
            "augroup END",
        ])
        if start_cc:
            fixture = self.root / "simplecc-fixture"
            fixture.write_bytes((PLUGIN_ROOT / "simplecc/test/fake_daemon.sh").read_bytes())
            if interaction_fixture:
                # Only the daemon wire replies are synthetic. Prepare/prompt,
                # PTY input and applying the edit use the real SimpleCC runtime.
                fixture.write_text("""#!/usr/bin/env python3
import json
from pathlib import Path
import sys
log = Path(__file__).with_suffix('.requests')
for line in sys.stdin:
    request = json.loads(line)
    with log.open('a') as output:
        output.write(json.dumps(request) + '\\n')
    kind = request['type']
    reply = {'id': request.get('id', 0)}
    if kind == 'initialize':
        reply.update(type='initialized', capabilities={'code_action_identity': True})
    elif kind == 'textDocument/prepareRename':
        reply.update(type='prepareRename', result={'placeholder': 'original'})
    elif kind == 'textDocument/rename':
        reply.update(type='rename', edit={'changes': [{
            'uri': request['uri'], 'edits': [{
                'line': 0, 'character': 0, 'end_line': 0,
                'end_character': 8, 'new_text': request['newName']}]}]})
    elif kind == 'textDocument/codeAction':
        reply.update(type='codeAction', generation=request['id'], uri=request['uri'], actions=[{
            'title': 'Fixture code action', 'kind': 'quickfix', 'index': 0}])
    elif kind == 'shutdown':
        break
    else:
        continue
    print(json.dumps(reply), flush=True)
""", encoding="utf-8")
            fixture.chmod(0o700)
            setup.extend([
                "let g:simplecc_daemon_path = " + vim_string(fixture),
                "autocmd VimEnter * setfiletype rust | SimpleCCStart",
            ])
        e = editor_class(
            self.root,
            authenticate=authenticate,
            vimrc_extra="\n".join(setup) + "\n" + extra_setup,
            extra_env={
                "HOME": str(self.home),
                "XDG_STATE_HOME": str(self.root / "state"),
                "XDG_CONFIG_HOME": str(self.root / "config"),
                "VIMRC_SKIP_PLUGINS": "1",
                "VIMRC_SKIP_UPDATE_CHECK": "1",
                **(extra_env or {}),
            },
        )
        self.editors.append(e)
        if start_cc and interaction_fixture:
            # The bridge can authenticate before SimpleCC has processed the
            # fixture's initialize reply. Probe the live provider before input.
            deadline = time.monotonic() + 6
            while e.snapshot()["workbench"]["lsp"]["status"] != "ready":
                if time.monotonic() >= deadline:
                    self.fail("SimpleCC did not finish initializing the interaction fixture")
                e.pump(0.025)
        return e

    def capture(self, e: Editor, expression: str, *, input_evidence=None):
        # A reused pathname can return the previous expression's JSON while
        # Vim is still draining queued PTY input (notably after yanking from a
        # documentation split). Give each request its own result identity.
        self.capture_serial = getattr(self, "capture_serial", 0) + 1
        output = self.root / f"capture-{self.capture_serial}.json"
        # A diagnostic message or a wrapped Ex line can otherwise leave the
        # probe at Vim's hit-enter prompt. Redraw after sampling, in the same
        # command, without sending another key or altering the user's layout.
        command = "call writefile([json_encode(" + expression + ")], " + vim_string(output) + ") | redraw"
        if input_evidence is None:
            e.ex(command)
        else:
            e.ex(command, input_evidence=input_evidence)
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            try:
                return json.loads(output.read_text(encoding="utf-8"))
            except (FileNotFoundError, json.JSONDecodeError):
                # writefile creates the file before filling it; a zero-byte
                # result is not an acknowledgement of the requested value.
                e.pump(0.02)
        metadata = capture_failure_metadata(e, output)
        if input_evidence is not None:
            metadata["pty_write_acceptance"] = input_evidence.metadata()
        self.fail("Vim did not finish capture; metadata=" + json.dumps(metadata, sort_keys=True))

    def workbench(self, e: Editor, command: str, *, state=None, ok=True):
        source = state or e.snapshot()
        return e.request("workbench", command=command, ok=ok, **{
            name: source[name] for name in ("window", "buffer", "changedtick", "line", "column")
        })

    def assert_pty_text(self, e: Editor, text: bytes):
        deadline = time.monotonic() + 3
        while text not in e.screen and time.monotonic() < deadline:
            e.pump(0.05)
        self.assertIn(text, e.screen, 'Real plugin interaction must reach the PTY')

    def test_real_configuration_handshake_and_native_report(self):
        e = self.editor(authenticate=False)
        self.assertFalse(e.state, "provider metadata must not precede authentication")
        e.authenticate()
        state = e.snapshot()
        self.assertEqual(state["workbench"]["provider"], "simple")
        self.assertTrue(state["workbench"]["native"])
        self.assertIn("simple_workbench", state["capabilities"])
        self.assertIn("simple_keys", state["capabilities"])
        self.assertNotIn("simple_files", state["capabilities"], "a missing finder must not be advertised")
        self.assertEqual(self.capture(e, "g:test_ready_count"), 1)

        self.workbench(e, "simple_workbench")
        e.state_where(lambda s: s.get("filetype") == "vimrcreport")
        report = self.capture(e, "getline(1, '$')")
        self.assertTrue(any("authenticated native Vim bridge" in line for line in report), report)
        frame = e.gui_frame()
        self.assertTrue(frame["supported"], frame["fallback_reason"])
        title = "JVide Workbench" if BUNDLED else "Simple Workbench"
        self.assertTrue(any(title in run["text"] for run in frame["runs"]))
        e.keys("q")
        e.state_where(lambda s: s.get("buffer") == state["buffer"])
        self.assertEqual(self.capture(e, "getline(1)"), "original line")

    def test_quick_open_from_native_action_returns_to_the_same_editor(self):
        e = self.editor()
        source = e.snapshot()
        self.assertIn("simple_quick_open", source["capabilities"])
        self.assertTrue(e.gui_frame()["supported"])
        e.screen.clear()
        self.workbench(e, "simple_quick_open", state=source)
        self.assert_pty_text(e, "快速导航".encode())
        e.keys(":2:4")
        self.assert_pty_text(e, "跳转".encode())
        e.keys("\r")
        current = e.state_where(lambda s: s.get("line") == 2 and s.get("column") == 4)
        for field in ("window", "buffer", "changedtick"):
            self.assertEqual(current[field], source[field])
        self.assertTrue(e.gui_frame()["supported"])
        stale = self.workbench(e, "simple_quick_open", state=source, ok=False)
        self.assertIn("cursor changed", stale["error"])
        self.assertEqual(self.capture(e, "len(popup_list())"), 0)

    @unittest.skipUnless((VIMRC_ROOT / "config/lsp/peek_text.vim").is_file(), "Needs JVide text Peek")
    def test_native_peek_text_uses_unsaved_matches_without_a_language_server(self):
        from test_render_popups import PopupEditor

        class PickerEditor(PopupEditor):
            render_protocol = 7

        (self.root / ".git").mkdir()
        e = self.editor(editor_class=PickerEditor)
        e.ex("call setline(1, '中 price cost price') | call cursor(1, 5)")
        source = e.snapshot()
        self.assertIn("simple_peek_text", source["capabilities"])
        self.assertTrue(e.gui_frame()["supported"])
        e.screen.clear()
        self.workbench(e, "simple_peek_text", state=source)
        self.assert_pty_text(e, b"1/2")
        frame = e.gui_frame()
        self.assertTrue(frame["supported"], frame["fallback_reason"])
        self.assertEqual(len(frame["popups"]), 1)
        text = "".join(run["text"] for run in frame["popups"][0]["runs"])
        self.assertIn("项目文本", text)
        self.assertIn("price", text)
        self.assertIn("1/2", text)
        e.keys("\x1b")
        self.assertEqual(self.capture(e, "[len(popup_list()), getline(1), col('.')]"),
                         [0, "中 price cost price", 5])
        self.assertEqual(e.file.read_text(encoding="utf-8"), "original line\nsecond line\n")

    def test_simplecc_definition_and_diagnostics_use_real_plugin_runtime(self):
        e = self.editor(start_cc=True)
        e.state_where(lambda s: s.get("workbench", {}).get("diagnostics", {}).get("error") == 1)
        state = e.snapshot()
        self.assertIn("definition", state["capabilities"])
        self.assertIn("simple_rename", state["capabilities"])
        self.assertNotIn("rename", state["capabilities"], "prompt-based rename is not rename{name}")
        self.assertEqual(state["workbench"]["diagnostics"]["warning"], 3)
        self.assertEqual(state["workbench"]["diagnostics"]["hint"], 2)
        # Real SimpleCCDefinition sends the fixture a textDocument/definition
        # request. Its asynchronous result moves Vim through the plugin's own
        # response handler; no test definition/hover command replaces it.
        e.request("definition")
        e.state_where(lambda s: s.get("line") == 2)
        self.assertEqual(self.capture(e, "line('.')"), 2)

    def test_simplecc_rename_prompt_cancel_accept_and_native_recovery(self):
        e = self.editor(start_cc=True, interaction_fixture=True)
        self.assertIn('simple_rename', e.snapshot()['capabilities'])
        original = e.snapshot()
        self.assertTrue(e.gui_frame()['supported'])

        def prompt():
            source = e.snapshot()
            e.screen.clear()
            request_id = e.next_id
            e.next_id += 1
            e.send({'id': request_id, 'action': 'workbench', 'command': 'simple_rename',
                    **{name: source[name] for name in ('window', 'buffer', 'changedtick', 'line', 'column')}})
            e.state_where(lambda s: s.get('mode', '').startswith('c'))
            frame = e.wait(lambda m: m.get('event') == 'render' and not m.get('supported', False)
                           and 'command' in m.get('fallback_reason', ''))
            self.assertIn('command', frame['fallback_reason'])
            self.assert_pty_text(e, b'Rename to: ')
            return request_id

        cancelled = prompt()
        e.keys(b'\x1b')
        e.state_where(lambda s: s.get('mode') == 'n')
        self.assertTrue(e.wait(lambda m: m.get('event') == 'response' and m.get('id') == cancelled)['ok'])
        self.assertTrue(e.gui_frame()['supported'])
        self.assertEqual(self.capture(e, "getline(1, '$')"), ['original line', 'second line'])
        self.assertEqual(e.snapshot()['buffer'], original['buffer'])

        accepted = prompt()
        e.keys(b'\x15renamed\r')
        e.state_where(lambda s: s.get('mode') == 'n' and s.get('modified'))
        self.assertTrue(e.wait(lambda m: m.get('event') == 'response' and m.get('id') == accepted)['ok'])
        self.assertTrue(e.gui_frame()['supported'])
        self.assertEqual(self.capture(e, "getline(1, '$')"), ['renamed line', 'second line'])
        self.assertEqual(e.snapshot()['buffer'], original['buffer'])
        requests = [json.loads(line) for line in (self.root / 'simplecc-fixture.requests').read_text().splitlines()]
        renames = [r for r in requests if r['type'] == 'textDocument/rename']
        self.assertEqual([r['newName'] for r in renames], ['renamed'])
        # A following ordinary PTY edit must reach the original Vim buffer.
        e.keys(b'A!\x1b')
        e.state_where(lambda s: s.get('mode') == 'n' and s.get('changedtick', 0) > original['changedtick'])
        self.assertEqual(self.capture(e, 'getline(1)'), 'renamed line!')

    def test_simplecc_code_action_popup_cancel_restores_native_buffer_and_input(self):
        e = self.editor(start_cc=True, interaction_fixture=True)
        original = e.snapshot()
        self.assertTrue(e.gui_frame()['supported'])
        e.screen.clear()
        request_id = e.next_id
        e.next_id += 1
        e.send({'id': request_id, 'action': 'workbench', 'command': 'simple_code_action',
                **{name: original[name] for name in ('window', 'buffer', 'changedtick', 'line', 'column')}})
        frame = e.wait(lambda m: m.get('event') == 'render' and not m.get('supported', False)
                       and 'popup' in m.get('fallback_reason', ''))
        self.assertIn('popup', frame['fallback_reason'])
        self.assert_pty_text(e, b'Code Actions')
        e.keys(b'\x1b')
        self.assertTrue(e.wait(lambda m: m.get('event') == 'response' and m.get('id') == request_id)['ok'])
        e.wait(lambda m: m.get('event') == 'render' and m.get('supported', False)
               and m.get('revision', 0) > frame['revision'])
        self.assertTrue(e.gui_frame()['supported'])
        self.assertEqual(e.snapshot()['buffer'], original['buffer'])
        self.assertEqual(self.capture(e, "getline(1, '$')"), ['original line', 'second line'])
        requests = [json.loads(line) for line in (self.root / 'simplecc-fixture.requests').read_text().splitlines()]
        self.assertEqual(sum(r['type'] == 'textDocument/codeAction' for r in requests), 1)
        self.assertFalse(any(r['type'] == 'textDocument/executeAction' for r in requests))
        e.keys(b'A!\x1b')
        e.state_where(lambda s: s.get('mode') == 'n' and s.get('changedtick', 0) > original['changedtick'])
        self.assertEqual(self.capture(e, 'getline(1)'), 'original line!')

    def test_simplewhichkey_blocking_popup_restores_native_buffer_and_input(self):
        e = self.editor()
        e.ex('let g:simplewhichkey_delay = 0')
        original = e.snapshot()
        self.assertTrue(e.gui_frame()['supported'])
        e.screen.clear()
        request_id = e.next_id
        e.next_id += 1
        e.send({'id': request_id, 'action': 'workbench', 'command': 'simple_keys',
                **{name: original[name] for name in ('window', 'buffer', 'changedtick', 'line', 'column')}})
        # getcharstr() blocks inside this real plugin action. The bridge must
        # retire native paint before invoking it, rather than wait for a timer.
        frame = e.wait(lambda m: m.get('event') == 'render' and not m.get('supported', False))
        self.assertTrue(any(word in frame['fallback_reason'].lower()
                            for word in ('popup', 'plugin', 'workbench')), frame)
        self.assert_pty_text(e, b'<Space>')
        e.keys(b'\x1b')
        self.assertTrue(e.wait(lambda m: m.get('event') == 'response' and m.get('id') == request_id)['ok'])
        e.wait(lambda m: m.get('event') == 'render' and m.get('supported', False)
               and m.get('revision', 0) > frame['revision'])
        self.assertTrue(e.gui_frame()['supported'])
        self.assertEqual(e.snapshot()['buffer'], original['buffer'])
        self.assertEqual(self.capture(e, "getline(1, '$')"), ['original line', 'second line'])
        e.keys(b'A!\x1b')
        e.state_where(lambda s: s.get('mode') == 'n' and s.get('changedtick', 0) > original['changedtick'])
        self.assertEqual(self.capture(e, 'getline(1)'), 'original line!')

    def test_context_cache_never_crosses_buffer_boundary(self):
        e = self.editor()
        e.ex("let b:simplegit_status_dict = {'head':'integration/中文','ahead':2,'added':4,'changed':3,'removed':1}")
        e.ex("let b:simplecc_diag_counts = {'error':2,'warning':3,'info':0,'hint':1}")
        first = e.snapshot()
        self.assertEqual(first["workbench"]["git"]["head"], "integration/中文")
        self.assertEqual(first["workbench"]["diagnostics"]["error"], 2)
        e.request("open", path=str(e.other))
        second = e.snapshot()
        self.assertNotEqual(first["buffer"], second["buffer"])
        self.assertEqual(second["workbench"]["git"]["head"], "")
        self.assertEqual(second["workbench"]["diagnostics"]["error"], 0)
        for key in ("window", "buffer", "changedtick"):
            self.assertEqual(second["workbench"][key], second[key])
        reply = self.workbench(e, "simple_workbench", state=first, ok=False)
        self.assertIn("palette", reply["error"].lower())
        self.assertEqual(e.snapshot()["buffer"], second["buffer"])

    def test_reloading_preserves_maps_and_refreshes_disabled_actions(self):
        e = self.editor()
        maps = "[maparg('<Space>fs', 'n'), maparg('<C-h>', 'n'), maparg('<Space>vw', 'n')]"
        before = self.capture(e, maps)
        self.assertEqual(before[0], "<Cmd>VimrcSave<CR>")
        self.assertIn("VimrcWorkbench", before[2])
        for _ in range(2):
            e.ex("execute 'source ' .. fnameescape(" + vim_string(VIMRC_ROOT / ".vimrc") + ")")
        after = self.capture(e, maps)
        self.assertEqual(before, after)
        self.assertEqual(self.capture(e, "g:test_ready_count"), 1)
        e.ex("let g:vimrc_workbench_disabled_actions = ['simple_keys']")
        self.assertNotIn("simple_keys", e.snapshot()["capabilities"])
        self.workbench(e, "simple_keys", ok=False)
        e.ex("let g:vimrc_workbench_enable = 0")
        state = e.snapshot()
        self.assertFalse(any(cap.startswith("simple_") for cap in state["capabilities"]))
        self.assertEqual(state.get("workbench", {}).get("provider", ""), "")

    def test_unknown_action_does_not_execute_ex_text(self):
        e = self.editor()
        state = e.snapshot()
        self.workbench(e, "simple_workbench|call setline(1, 'injected')", state=state, ok=False)
        self.assertEqual(self.capture(e, "getline(1)"), "original line")
        self.assertEqual(e.snapshot()["buffer"], state["buffer"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
