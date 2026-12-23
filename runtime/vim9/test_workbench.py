#!/usr/bin/env python3
"""Real Vim contract tests for optional, source-bound workbench providers.

These fixtures test the bridge boundary, not an external LSP/Git server.
The companion test_vimrc_workbench suite exercises the actual user's plugins.
"""

from pathlib import Path
import json
import tempfile
import time
import unittest

from test_bridge import Editor, VIM


PROVIDER = """
let g:workbench_actions = ['simple_files', 'simple_rename', 'simple_workbench', 'definition', 'hover', 'references', 'format']
function! VimrcWorkbenchCapabilities() abort
  return g:workbench_actions
endfunction
function! VimrcWorkbenchAction(action) abort
  call writefile([a:action], 'workbench-actions.marker', 'a')
endfunction
function! VimrcWorkbenchState() abort
  return get(g:, 'workbench_state', {'provider': 'simple', 'native': get(g:, 'jterm_vim9_connected', v:false)})
endfunction
function! VimrcWorkbenchDiagnostics() abort
  return get(g:, 'workbench_diagnostics', {})
endfunction
autocmd User JTermVim9Ready call writefile([string(g:jterm_vim9_connected), string(g:jterm_vim9_render_protocol), string(g:jterm_vim9_quick_results), string(g:jterm_vim9_quickfix_results), string(exists('$JTERM_VIM9_TOKEN'))], 'workbench-ready.marker')
autocmd User JTermVim9Disconnected call writefile([string(g:jterm_vim9_connected), string(g:jterm_vim9_render_protocol), string(g:jterm_vim9_quick_results), string(g:jterm_vim9_quickfix_results)], 'workbench-disconnected.marker', 'a')
"""


@unittest.skipUnless(VIM, "Install Vim 9 for real workbench tests")
class WorkbenchTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="jterm-workbench-")
        self.root = Path(self.temp.name)
        self.editors = []

    def tearDown(self):
        for editor in self.editors:
            editor.close()
        self.temp.cleanup()

    def editor(self, extra="", **kwargs):
        result = Editor(self.root, vimrc_extra=PROVIDER + extra, **kwargs)
        self.editors.append(result)
        return result

    def test_debugger_requires_matching_stop_and_source_and_only_publishes_phase(self):
        e = self.editor()
        e.ex("let g:workbench_actions = ['simple_files','simple_debug_next','simple_debug_file']")
        e.ex("let g:workbench_state = {'provider':'simple','root':getcwd(),"
             "'debug':{'phase':'paused','epoch':18,'variables':['private local'],'output':'private log'}}")
        state = e.snapshot()
        source = self.source(state)
        self.assertEqual((state["workbench"]["debug_phase"], state["workbench"]["debug_epoch"]), ("paused", 18))
        self.assertNotIn("private local", json.dumps(state))
        self.assertNotIn("private log", json.dumps(state))
        args = dict(source, command="simple_debug_next")
        e.request("workbench", ok=False, **args)
        e.request("workbench_debug", ok=False, **args)
        e.request("workbench_debug", command="simple_files", ok=False, debug_epoch=18, **source)
        for epoch in [0, -1, 17, "18", True, 19]:
            e.request("workbench_debug", ok=False, debug_epoch=epoch, **args)
        e.request("workbench_debug", debug_epoch=18, **args)
        e.ex("let g:workbench_state.debug.epoch = 19")
        e.request("workbench_debug", ok=False, debug_epoch=18, **args)
        e.ex("call cursor(2, 1)")
        e.request("workbench_debug", ok=False, debug_epoch=19, **args)
        e.ex("let g:workbench_state.remote = {'connected': v:true}")
        new = e.snapshot()
        self.assertEqual(new["workbench"]["debug_epoch"], 0)
        e.request("workbench_debug", command="simple_debug_next", ok=False,
                  debug_epoch=19, **self.source(new))
        self.assertEqual((self.root / "workbench-actions.marker").read_text().splitlines(),
                         ["simple_debug_next"])

    def query_editor(self):
        return self.editor(extra="""
let g:workbench_actions = ['simple_quick_open']
function! VimrcWorkbenchQuery(query) abort
  call writefile([json_encode(a:query)], 'queries.marker', 'a')
  return get(g:, 'accept_query', v:true)
endfunction
""")

    @staticmethod
    def source(state):
        return {name: state[name] for name in ["window", "buffer", "changedtick", "line", "column"]}

    def test_authenticated_lifecycle_and_disconnect_are_observable(self):
        e = self.editor(authenticate=False)
        self.assertFalse((self.root / "workbench-ready.marker").exists())
        e.authenticate()
        self.assertEqual((self.root / "workbench-ready.marker").read_text(), "v:true\n1\n1\nv:true\n0\n")
        state = e.snapshot()
        self.assertIs(state["workbench"]["native"], True)
        for name in ("window", "buffer", "changedtick"):
            self.assertEqual(state["workbench"][name], state[name])
        e.connection.close()
        e.connection = None
        deadline = time.monotonic() + 2
        marker = self.root / "workbench-disconnected.marker"
        # writefile() creates the file before writing its contents. Waiting
        # for existence alone races the real callback under parallel builds.
        while time.monotonic() < deadline:
            if marker.exists() and marker.read_text() == "v:false\n0\n0\nv:false\n":
                break
            e.pump(0.02)
        self.assertEqual(marker.read_text(), "v:false\n0\n0\nv:false\n")
        self.assertIsNone(e.process.poll(), "a lost provider bridge must leave Vim alive")

    def test_capabilities_are_closed_bounded_and_rechecked(self):
        e = self.editor()
        e.ex("let g:workbench_actions = ['eval', 'simple_files', 'simple_files', 'rename', 'hover'] + repeat(['unknown'], 80)")
        state = e.snapshot()
        self.assertNotIn("eval", state["capabilities"])
        self.assertNotIn("rename", state["capabilities"])
        self.assertEqual(state["capabilities"].count("simple_files"), 1)
        e.request("workbench", command="simple_files", **self.source(state))
        self.assertEqual((self.root / "workbench-actions.marker").read_text(), "simple_files\n")
        e.ex("let g:workbench_actions = []")
        e.request("workbench", command="simple_files", ok=False, **self.source(e.snapshot()))
        self.assertEqual((self.root / "workbench-actions.marker").read_text(), "simple_files\n")
        e.ex("delfunction VimrcWorkbenchAction")
        self.assertNotIn("simple_workbench", e.snapshot()["capabilities"])

    def test_modern_actions_require_complete_sources_and_observe_provider_limit(self):
        e = self.editor()
        e.ex("call setline(1, ['first', 'second']) | call cursor(1, 1)")
        actions = [
            'simple_quick_open', 'simple_actions', 'simple_problems',
            'simple_finder_windows', 'simple_changes', 'simple_window_zoom',
            'simple_todos', 'simple_finder_related', 'simple_finder_changes',
            'simple_compare_select', 'simple_compare_show', 'simple_compare_clear',
            'simple_disk_diff', 'simple_git_pick_diff', 'simple_git_pick_log',
            'simple_git_pick_file_log', 'simple_git_review', 'simple_git_review_staged',
            'simple_timeline', 'simple_timeline_undo', 'simple_next_project_diagnostic',
            'simple_prev_project_diagnostic', 'simple_peek_text', 'simple_resume_peek',
            'simple_peek_definition', 'simple_peek_references',
            'simple_rename_preview', 'simple_format_preview', 'simple_imports_preview',
            'simple_fix_preview', 'simple_task_history', 'simple_task_log',
            'simple_task_find', 'simple_replace',
            'simple_terminal_project', 'simple_terminal_project_pick', 'simple_terminal_pick',
            'simple_terminal_quickfix', 'simple_task_run', 'simple_task_stop',
            'simple_task_rerun_failed', 'simple_task_quickfix', 'simple_task_locations',
            'simple_git_project_hunks', 'simple_project_diagnostics', 'simple_treesitter_pick',
            'simple_remote', 'simple_remote_recent', 'simple_markdown_project_tasks',
            'simple_finder_quickfix', 'simple_key_search', 'simple_git_grep_changed',
            'simple_test_nearest', 'simple_test_file', 'simple_test_project', 'simple_test_last',
            'simple_test_results', 'simple_test_next', 'simple_test_prev', 'simple_inspector',
            'simple_file_items', 'simple_test_setup']
        # Unknown IDs and duplicates still occupy slots in the bounded input.
        e.ex(f"let g:workbench_actions = repeat(['unknown'], {143 - len(actions)}) + ['simple_files'] + "
             + str(actions) + " + ['simple_recent']")
        state = e.snapshot()
        self.assertTrue(set(actions) <= set(state["capabilities"]))
        self.assertNotIn("simple_recent", state["capabilities"])
        source = self.source(state)
        legacy = {field: source[field] for field in ("window", "buffer", "changedtick")}
        e.request("workbench", command="simple_files", **legacy)
        for action in actions:
            e.request("workbench", command=action, ok=False, **legacy)
            e.request("workbench", command=action, **source)
        e.request("workbench", command="simple_recent", ok=False, **source)
        e.request("workbench", command="simple_quick_open|quit", ok=False, **source)
        e.ex("call cursor(2, 1)")
        e.request("workbench", command="simple_quick_open", ok=False, **source)
        e.ex("let g:workbench_actions = []")
        e.request("workbench", command="simple_actions", ok=False, **self.source(e.snapshot()))
        self.assertEqual((self.root / "workbench-actions.marker").read_text().splitlines(),
                         ["simple_files", *actions])

    def test_peek_text_requires_a_live_provider_and_the_original_cursor(self):
        e = self.editor()
        e.ex("call setline(1, '中 price cost') | call cursor(1, 5)")
        old = e.snapshot()
        self.assertNotIn("simple_peek_text", old["capabilities"])
        e.request("workbench", command="simple_peek_text", ok=False, **self.source(old))
        # Text Peek can be the only provider, even without a language server.
        e.ex("let g:workbench_actions = ['simple_peek_text']")
        state = e.snapshot()
        self.assertIn("simple_peek_text", state["capabilities"])
        e.ex("call cursor(1, 11)")
        e.request("workbench", command="simple_peek_text", ok=False, **self.source(state))
        current = self.source(e.snapshot())
        e.request("workbench", command="simple_peek_text", **current)
        e.ex("let g:workbench_actions = []")
        e.request("workbench", command="simple_peek_text", ok=False, **current)
        self.assertEqual((self.root / "workbench-actions.marker").read_text(), "simple_peek_text\n")

    def test_resume_peek_rechecks_source_and_session_availability(self):
        e = self.editor()
        e.ex("let g:workbench_actions = ['simple_peek_text']")
        e.ex("call setline(1, '中 price') | call cursor(1, 5)")
        state = e.snapshot()
        command = "simple_resume_peek"
        self.assertNotIn(command, state["capabilities"])
        e.request("workbench", command=command, ok=False, **self.source(state))
        e.ex("let g:workbench_actions = ['simple_resume_peek'] | "
             "doautocmd <nomodeline> User JVidePeekHistoryChanged")
        offered = lambda s: command in s["capabilities"]
        live = e.state if offered(e.state) else e.state_where(offered)
        self.assertEqual(self.source(state), self.source(live))
        e.ex("call cursor(1, 1)")
        e.request("workbench", command=command, ok=False, **self.source(state))
        current = e.snapshot()
        self.assertIn(command, current["capabilities"])
        e.request("workbench", command=command, **self.source(current))
        e.ex("let g:workbench_actions = []")
        e.request("workbench", command=command, ok=False, **self.source(current))
        self.assertEqual((self.root / "workbench-actions.marker").read_text(), command + "\n")

    def test_call_hierarchy_rechecks_direction_source_and_active_picker(self):
        e = self.editor()
        incoming, outgoing = "simple_incoming_calls", "simple_outgoing_calls"
        e.ex(f"let g:workbench_actions = ['{incoming}', '{outgoing}']")
        e.ex("call setline(1, '中 caller()') | call cursor(1, 5)")
        source = self.source(e.snapshot())
        self.assertEqual(source["column"], 5)
        e.request("workbench", command=incoming, **source)
        e.ex("call cursor(1, 1)")
        stale = e.request("workbench", command=outgoing, ok=False, **source)
        self.assertIn("cursor changed", stale["error"])
        e.ex("call setline(1, '中 callee()') | call cursor(1, 5)")
        stale = e.request("workbench", command=incoming, ok=False, **source)
        self.assertIn("source changed", stale["error"])
        current = self.source(e.snapshot())
        e.ex(f"let g:workbench_actions = ['{outgoing}']")
        refused = e.request("workbench", command=incoming, ok=False, **current)
        self.assertIn("unavailable", refused["error"])
        e.ex("let g:picker = popup_create(['callee'], {}) | "
             "call setwinvar(g:picker, 'jterm_native_popup_keys', 1)")
        busy = e.request("workbench", command=outgoing, ok=False, **current)
        self.assertIn("picker", busy["error"])
        e.ex("call popup_close(g:picker)")
        e.request("workbench", command=outgoing, **current)
        self.assertEqual((self.root / "workbench-actions.marker").read_text().splitlines(),
                         [incoming, outgoing])

    def test_quick_query_is_a_negotiated_data_request(self):
        e = self.query_editor()
        state = e.snapshot()
        self.assertIn("simple_quick_query", state["capabilities"])
        source = self.source(state)
        e.request("workbench", command="simple_quick_query", ok=False, **source)
        self.assertFalse((self.root / "workbench-actions.marker").exists())
        queries = list("@#!=~%^,;*") + [
            "!  中文 |call writefile(['bad'], 'PWNED') \"\\  ",
            r"@literal\u0000", "#" + "🦀" * 255,
        ]
        for text in queries:
            e.request("workbench_query", query=text, **source)
        self.assertFalse((self.root / "PWNED").exists())
        for value in ("v:false", "1", "'yes'"):
            e.ex("let g:accept_query = " + value)
            e.request("workbench_query", query="=filter", ok=False, **source)
        e.ex("let g:workbench_actions = ['simple_quick_query']")
        self.assertNotIn("simple_quick_query", e.snapshot()["capabilities"])
        e.request("workbench_query", query="@disabled", ok=False, **source)
        e.ex("let g:workbench_actions = ['simple_quick_open'] | delfunction VimrcWorkbenchQuery")
        self.assertNotIn("simple_quick_query", e.snapshot()["capabilities"])
        e.request("workbench_query", query="@missing", ok=False, **source)
        recorded = (self.root / "queries.marker").read_text().splitlines()
        self.assertEqual(list(map(json.loads, recorded)), queries + ["=filter"] * 3)

    def test_extended_queries_require_live_opt_in_and_cannot_be_actions_or_picks(self):
        e = self.query_editor()
        source = self.source(e.snapshot())
        prefixes = "]$+&'?"
        for prefix in prefixes:
            e.request("workbench_query", query=prefix, ok=False, **source)
        e.ex("let g:workbench_actions += ['simple_quick_query_v2']")
        self.assertNotIn("simple_quick_query_v2", e.snapshot()["capabilities"])
        e.ex("function! VimrcWorkbenchQueryV2(q) abort\n"
             "call writefile([json_encode(a:q)], 'v2.marker', 'a')\n"
             "return v:true\nendfunction")
        self.assertIn("simple_quick_query_v2", e.snapshot()["capabilities"])
        e.request("workbench", command="simple_quick_query_v2", ok=False, **source)
        queries = [p + "中文 | quit" for p in prefixes]
        for query in queries:
            e.request("workbench_query", query=query, **source)
            e.request("workbench_pick", query=query, ok=False, **source)
        for query in ["?x\n", "+x\x80", "&" + "字" * 256]:
            e.request("workbench_query", query=query, ok=False, **source)
        e.ex("delfunction VimrcWorkbenchQueryV2")
        e.request("workbench_query", query="?keys", ok=False, **source)
        e.request("workbench_query", query="!text", **source)
        self.assertEqual([json.loads(q) for q in (self.root / "v2.marker").read_text().splitlines()], queries)

    def test_quick_query_rejects_malformed_or_stale_sources_and_busy_vim(self):
        e = self.query_editor()
        source = self.source(e.snapshot())
        for key in source:
            missing = dict(source)
            del missing[key]
            e.request("workbench_query", query="@symbol", ok=False, **missing)
            stale = dict(source)
            stale[key] += 1
            e.request("workbench_query", query="@symbol", ok=False, **stale)
        for text in ("", 1, [], "./@name", "~/src", "~alice/src", ">save", ":2", "@abc\0def",
                     "@\r", "@\n", "@\t", "@\x7f", "@\x9f", "@" + "字" * 256):
            e.request("workbench_query", query=text, ok=False, **source)
        e.keys("i")
        e.state_where(lambda s: s.get("mode") == "i")
        e.request("workbench_query", query="@symbol", ok=False, **source)
        e.keys(b"\x1b")
        e.state_where(lambda s: s.get("mode") == "n")
        e.ex("call popup_menu(['active'], {})")
        e.request("workbench_query", query="@symbol", ok=False, **source)
        self.assertFalse((self.root / "queries.marker").exists())

    def file_editor(self):
        return self.editor(extra="""
let g:workbench_actions = ['simple_quick_open', 'simple_inspector', 'simple_treesitter_pick']
let g:row = {'kind':'symbol','label':'登录','line':2,'column':4,'detail':'symbol method',
            \ 'fingerprint':repeat('a', 64), 'private':'secret-selector'}
let g:rows = [g:row]
function! VimrcWorkbenchQuery(q) abort
  return v:true
endfunction
function! VimrcWorkbenchQueryV3(q) abort
  call writefile([a:q], 'filter.marker')
  return v:true
endfunction
function! VimrcWorkbenchFileItemsEnabled() abort
  return get(g:, 'enabled', v:true)
endfunction
function! VimrcWorkbenchFileItems() abort
  return g:rows
endfunction
""")

    def test_file_items_jump_without_trusting_host_positions_or_old_provider_data(self):
        e = self.file_editor()
        state = e.snapshot()
        self.assertIn("simple_file_results", state["capabilities"])
        self.assertNotIn("secret-selector", json.dumps(state))
        item, = state["file_items"]
        self.assertEqual(set(item), {"kind", "label", "detail", "line", "column", "fingerprint"})
        source = self.source(state)
        target = {"fingerprint": item["fingerprint"]}
        pick = dict(source, query="@登录", file_item=target)
        e.request("workbench", command="simple_quick_query_v3", ok=False, **source)
        for change in ({"target_buffer": 2}, {"diagnostic": {}}, {"quickfix": {}},
                       {"file_item": dict(target, line=1)}, {"query": "%登录"}, {"query": "@"}):
            e.request("workbench_pick", ok=False, **dict(pick, **change))
        e.ex("let g:row.label = 'renamed'")
        e.request("workbench_pick", ok=False, **pick)
        e.ex("let g:row.label = '登录' | let g:row.fingerprint = repeat('b', 64)")
        e.request("workbench_pick", ok=False, **pick)
        e.ex("let g:row.fingerprint = repeat('a', 64) | call remove(g:workbench_actions, -1)")
        e.request("workbench_pick", ok=False, **pick)
        self.assertEqual(self.source(e.snapshot()), source)
        e.request("workbench_pick", **dict(pick, query="["))
        jumped = e.snapshot()
        self.assertEqual((jumped["line"], jumped["column"]), (2, 4))
        e.request("workbench_pick", ok=False, **dict(pick, query="["))
        self.assertEqual(jumped["quickfix"], state["quickfix"])

    def test_preview_is_distinct_local_source_bound_and_opaque(self):
        e = self.file_editor()
        state = e.snapshot()
        self.assertNotIn("simple_file_peek", state["capabilities"])
        item = {"fingerprint": state["file_items"][0]["fingerprint"]}
        pick = dict(self.source(state), query="@登录", file_item=item)
        e.request("workbench_peek", ok=False, **pick)
        e.ex("let g:workbench_actions += ['simple_file_items']")
        e.ex("function! VimrcWorkbenchFilePeek(q, id) abort\n"
             "call writefile([a:q,a:id], 'peek.marker')\n"
             "return get(g:, 'allow_peek', v:true)\nendfunction")
        self.assertIn("simple_file_peek", e.snapshot()["capabilities"])
        for change in ({"query": "%other"}, {"query": "&login"}, {"line": 2},
                       {"file_item": dict(item, line=1)}, {"diagnostic": {}},
                       {"file_item": {"fingerprint": "a" * 64}}):
            e.request("workbench_peek", ok=False, **dict(pick, **change))
        e.request("workbench", command="simple_file_peek", ok=False, **self.source(state))
        marker = self.root / "peek.marker"
        self.assertFalse(marker.exists())
        e.request("workbench_peek", **pick)
        self.assertEqual(marker.read_text().splitlines(), ["@登录", "a" * 64])
        self.assertEqual(self.source(e.snapshot()), self.source(state))
        e.ex("let g:allow_peek = v:false")
        e.request("workbench_peek", ok=False, **dict(pick, query="[中文 | quit"))
        self.assertEqual(marker.read_text().splitlines(), ["[中文 | quit", "a" * 64])
        marker.unlink()
        for change in ("let g:enabled = v:false", "let g:enabled = v:true | let g:row.line = 1",
                       "let g:row.line = 2 | let g:simpleremote_workspace = {'id':1}",
                       "unlet g:simpleremote_workspace | delfunction VimrcWorkbenchFilePeek"):
            e.ex(change)
            e.request("workbench_peek", ok=False, **pick)
            self.assertFalse(marker.exists())
        self.assertEqual(self.source(e.snapshot()), self.source(state))

    def test_file_actions_are_opaque_scoped_and_never_fall_back_to_jump(self):
        e = self.file_editor()
        e.ex("let g:workbench_actions += ['simple_file_items'] | let g:row.kind = 'test' | let g:row.actions = ['run','debug','failure','log']")
        old = e.snapshot()
        self.assertNotIn("simple_file_actions", old["capabilities"])
        e.ex("function! VimrcWorkbenchFilePeek(q, id) abort\nreturn v:true\nendfunction")
        e.ex("function! VimrcWorkbenchFileAction(q, id, op) abort\n"
             "call writefile([a:q,a:id,a:op], 'file-action.marker')\n"
             "return get(g:, 'allow_action', v:true)\nendfunction")
        e.ex("let g:workbench_state = {'provider':'simple','root':getcwd(),'debug':{'phase':'idle','epoch':18,'variables':['private value']}}")
        state = e.snapshot()
        self.assertIn("simple_file_actions", state["capabilities"])
        self.assertNotIn("secret-selector", json.dumps(state))
        self.assertNotIn("private value", json.dumps(state))
        item = {"fingerprint":state["file_items"][0]["fingerprint"]}
        args = dict(self.source(state), query="[test", file_item=item, operation="run")
        marker = self.root / "file-action.marker"
        for change in ({"operation":"unknown"}, {"operation":"diff"}, {"operation":""},
                       {"query":"@login"}, {"query":"%login"}, {"line":2},
                       {"file_item":dict(item, line=2)}, {"command":"simple_file_actions"}):
            e.request("workbench_file_action", ok=False, **dict(args, **change))
            self.assertFalse(marker.exists())
        e.request("workbench_file_action", **args)
        self.assertEqual(marker.read_text().splitlines(), ["[test", "a" * 64, "run"])
        self.assertEqual(self.source(e.snapshot()), self.source(state))
        marker.unlink()
        e.ex("let g:row.actions = ['log']")
        e.request("workbench_file_action", ok=False, **args)
        e.ex("let g:row.actions = ['run','debug','failure','log'] | let g:workbench_state.debug.epoch = 19")
        e.request("workbench_file_action", ok=False, **dict(args, operation="debug"))
        self.assertFalse(marker.exists())
        fresh = e.snapshot()
        current = dict(self.source(fresh), query="[test", file_item={"fingerprint":fresh["file_items"][0]["fingerprint"]}, operation="debug")
        e.request("workbench_file_action", **current)
        self.assertEqual(marker.read_text().splitlines()[-1], "debug")
        marker.unlink()
        e.ex("let g:allow_action = v:false")
        e.request("workbench_file_action", ok=False, **current)
        self.assertEqual(self.source(e.snapshot()), self.source(state))
        marker.unlink()
        e.ex("delfunction VimrcWorkbenchFileAction")
        e.request("workbench_file_action", ok=False, **current)
        self.assertFalse(marker.exists())
        self.assertNotIn("simple_file_actions", e.snapshot()["capabilities"])

    def test_file_items_filter_fallback_and_provider_limits(self):
        e = self.file_editor()
        e.ex("let g:rows = map(range(150), {i, _ -> extend(copy(g:row), {'label': string(i)})})")
        state = e.snapshot()
        self.assertEqual(len(state["file_items"]), 128)
        e.ex("let g:rows = map(range(150), {i, _ -> extend(copy(g:row), {'label': repeat('数',255)..string(i)})})")
        rows = e.snapshot()["file_items"]
        self.assertTrue(0 < len(rows) < 128)
        self.assertLessEqual(len(json.dumps(rows, ensure_ascii=False, separators=(',', ':')).encode()), 65536)
        e.ex("let g:rows = [v:null, {}, extend(copy(g:row), {'kind':'command'}), "
             "extend(copy(g:row), {'line':999}), g:row, g:row]")
        valid = e.snapshot()
        self.assertEqual(len(valid["file_items"]), 1)
        pick = dict(self.source(valid), query="[symbol",
                    file_item={"fingerprint":valid["file_items"][0]["fingerprint"]})
        e.ex("let g:enabled = v:false")
        e.request("workbench_pick", ok=False, **pick)
        self.assertNotIn("simple_file_results", e.snapshot()["capabilities"])
        e.request("workbench_query", query="[中文 | quit", **self.source(valid))
        self.assertEqual((self.root / "filter.marker").read_text(), "[中文 | quit\n")
        e.ex("let g:enabled = v:true | let g:simpleremote_workspace = {'id':1}")
        self.assertNotIn("file_items", e.snapshot())
        e.request("workbench_pick", ok=False, **pick)
        e.ex("unlet g:simpleremote_workspace | delfunction VimrcWorkbenchQueryV3")
        self.assertNotIn("simple_quick_query_v3", e.snapshot()["capabilities"])
        e.request("workbench_query", query="[symbol", ok=False, **self.source(valid))

    def buffer_pick(self, e):
        e.ex("let g:workbench_actions += ['simple_buffers'] | badd other.txt")
        state = e.snapshot()
        target = next(b for b in state["buffers"] if b["name"] == str(e.other))
        return dict(self.source(state), query="%other", target_buffer=target["id"],
                    target_name=target["name"], target_modified=target["modified"])

    def quickfix_editor(self):
        e = self.query_editor()
        e.other.write_text("A界é🙂Z\n", encoding="utf-8")
        e.ex("let g:workbench_actions += ['simple_finder_quickfix', 'simple_buffers', 'simple_problems']")
        e.ex("function! VimrcWorkbenchQueryV2(q) abort\nreturn VimrcWorkbenchQuery(a:q)\nendfunction")
        e.ex("function! VimrcWorkbenchResultsV2() abort\nreturn get(g:, 'results', v:true)\nendfunction")
        e.ex("let g:items = [{'bufnr':bufnr(),'lnum':2,'text':'first'},"
             "{'filename':'other.txt','lnum':1,'col':7,'type':'W','text':'needle 编辑',"
             "'user_data':{'token':'secret-payload'}}]")
        e.ex("call setqflist([], ' ', {'items':g:items,'context':{'key':'secret-context'}}) | clearjumps")
        return e

    def quickfix_pick(self, state, row=1):
        current = state["quickfix"]
        item = current["items"][row]
        return dict(self.source(state), query="&needle", quickfix={
            "index": item["index"], "fingerprint": item["fingerprint"],
            "list_id": current["list_id"], "changedtick": current["changedtick"]})

    def test_quickfix_direct_jump_preserves_index_byte_column_and_jump_history(self):
        e = self.quickfix_editor()
        state = e.snapshot()
        self.assertIn("simple_quickfix_results", state["capabilities"])
        self.assertNotIn("secret-", json.dumps(state))
        rows = state["quickfix"]["items"]
        self.assertEqual(rows[0]["column"], 1)
        self.assertRegex(rows[1]["fingerprint"], "^[0-9a-f]{64}$")
        self.assertEqual({k: v for k, v in rows[1].items() if k != "fingerprint"},
                         dict(index=2, file=str(e.other), line=1, column=7, text="needle 编辑", kind="warning"))
        e.request("workbench_pick", **self.quickfix_pick(state))
        jumped = e.snapshot()
        self.assertEqual((jumped["file"], jumped["line"], jumped["column"]), (str(e.other), 1, 7))
        self.assertEqual(jumped["quickfix"]["index"], 2)
        e.keys(b"\x0f")
        e.state_where(lambda s: s["file"] == str(e.file))
        self.assertFalse((self.root / "queries.marker").exists())

    def test_quickfix_requires_explicit_opt_in_and_local_source_at_dispatch(self):
        e = self.quickfix_editor()
        pick = self.quickfix_pick(e.snapshot())
        e.request("workbench", command="simple_quickfix_results", ok=False, **self.source(e.snapshot()))
        for change, restore in [
            ("let g:results = 1", "unlet g:results"),
            ("let g:results = v:false", "unlet g:results"),
            ("let g:workbench_state = {'remote':{'connected':v:true}}", "unlet g:workbench_state"),
            ("let g:workbench_state = {'root':'/outside'}", "unlet g:workbench_state"),
            ("let g:simpleremote_workspace = {'kind':'connecting'}", "unlet g:simpleremote_workspace"),
            ("let g:simpleremote_status = 'connecting server'", "unlet g:simpleremote_status"),
            ("let g:vimrc_remote_workspace = {'root':'/remote'}", "unlet g:vimrc_remote_workspace"),
            ("let b:simpleremote_path = '/remote/main.txt'", "unlet b:simpleremote_path"),
            ("let b:vimrc_remote_read = {'pending':1}", "unlet b:vimrc_remote_read"),
            ("setlocal buftype=nofile", "setlocal buftype="),
            ("let g:workbench_actions = ['simple_quick_open', 'simple_quickfix_results']",
             "let g:workbench_actions += ['simple_finder_quickfix']"),
            ("delfunction VimrcWorkbenchResultsV2", None),
        ]:
            with self.subTest(change=change):
                e.ex(change)
                state = e.snapshot()
                self.assertNotIn("simple_quickfix_results", state["capabilities"])
                self.assertEqual(set(state["quickfix"]), {"count", "index", "source", "title"})
                e.request("workbench_pick", ok=False, **pick)
                if restore:
                    e.ex(restore)
        # The V2 picker still works without direct results.
        e.request("workbench_query", query="&needle", **self.source(e.snapshot()))
        self.assertEqual((self.root / "queries.marker").read_text().strip(), '"&needle"')

    def test_quickfix_target_projection_and_disk_change_reject_the_original_row(self):
        e = self.quickfix_editor()
        pick = self.quickfix_pick(e.snapshot())
        e.other.write_text("longer contents")
        e.request("workbench_pick", ok=False, **pick)
        pick = self.quickfix_pick(e.snapshot())
        e.ex("call setbufvar('other.txt','simpleremote_workspace_id',3)")
        e.request("workbench_pick", ok=False, **pick)
        projected = e.snapshot()
        self.assertEqual([r['index'] for r in projected["quickfix"]["items"]], [1])
        self.assertNotIn("needle", json.dumps(projected["diagnostics"]))
        e.ex("call setbufvar('other.txt','simpleremote_workspace_id',0)")
        e.ex("function! VimrcProjectBuffer(buf) abort\nreturn a:buf == bufnr() ? v:true : v:false\nendfunction")
        e.request("workbench_pick", ok=False, **pick)
        self.assertEqual([r['index'] for r in e.snapshot()["quickfix"]["items"]], [1])
        self.assertEqual(e.snapshot()["file"], str(e.file))

    def test_quickfix_rejects_malformed_mixed_and_stale_identities(self):
        e = self.quickfix_editor()
        state = e.snapshot()
        pick = self.quickfix_pick(state)
        target = pick["quickfix"]
        for field in target:
            e.request("workbench_pick", ok=False, **dict(pick, quickfix={
                k: v for k, v in target.items() if k != field}))
        for change in [dict(index=1), dict(index=True), dict(index=65), dict(list_id=0),
                       dict(changedtick=False), dict(changedtick=-1), dict(fingerprint="a" * 64),
                       dict(fingerprint=target["fingerprint"] + "a"), dict(path=str(e.other))]:
            e.request("workbench_pick", ok=False, **dict(pick, quickfix=dict(target, **change)))
        for change in [dict(query="&　 "), dict(query="%needle"), dict(query="=needle"), dict(column=2),
                       dict(diagnostic={}), dict(target_buffer=2), dict(target_modified=False), dict(target_name="")]:
            e.request("workbench_pick", ok=False, **dict(pick, **change))
        # The list and source do not change when a target is loaded or edited.
        e.ex("call bufload('other.txt')")
        e.request("workbench_pick", ok=False, **pick)
        loaded = self.quickfix_pick(e.snapshot())
        e.ex("call setbufline('other.txt', 1, 'edited target')")
        e.request("workbench_pick", ok=False, **loaded)
        edited = self.quickfix_pick(e.snapshot())
        self.assertEqual(edited["quickfix"]["changedtick"], target["changedtick"])
        self.assertNotEqual(edited["quickfix"]["fingerprint"], loaded["quickfix"]["fingerprint"])
        e.ex("call setqflist(g:items, 'r')")
        replaced = self.quickfix_pick(e.snapshot())
        self.assertEqual(replaced["quickfix"]["list_id"], target["list_id"])
        self.assertNotEqual(replaced["quickfix"]["changedtick"], target["changedtick"])
        e.request("workbench_pick", ok=False, **edited)
        e.ex("call setqflist(g:items)")
        self.assertNotEqual(self.quickfix_pick(e.snapshot())["quickfix"]["list_id"], target["list_id"])
        e.request("workbench_pick", ok=False, **pick)
        self.assertEqual(self.source(e.snapshot()), self.source(state))
        self.assertEqual(e.snapshot()["quickfix"]["index"], 1)

    def test_quickfix_never_autowrites_or_discards_the_source(self):
        e = self.quickfix_editor()
        original = e.file.read_bytes()
        e.ex("set nohidden autowrite | call setline(1, 'unsaved')")
        pick = self.quickfix_pick(e.snapshot())
        e.request("workbench_pick", ok=False, **pick)
        e.ex("set hidden | setlocal bufhidden=wipe")
        e.request("workbench_pick", ok=False, **pick)
        self.assertEqual(e.file.read_bytes(), original)
        self.assertTrue(e.snapshot()["modified"])
        self.assertEqual(e.snapshot()["quickfix"]["index"], 1)

    def test_quickfix_limits_private_data_paths_and_positions(self):
        e = self.quickfix_editor()
        with tempfile.TemporaryDirectory(prefix=self.root.name + "-sibling-") as outside:
            secret = Path(outside, "secret.txt")
            secret.write_text("private\n")
            (self.root / "link").symlink_to(secret)
            e.ex("call setqflist([{'filename':'link','lnum':1,'text':'outside-link'},"
                 f"{{'filename':'{secret}','lnum':1,'text':'outside-sibling'}},"
                 "{'filename':'other.txt','lnum':1,'valid':0,'text':'invalid'},"
                 "{'filename':'main.txt','lnum':99,'text':'stale-line'},"
                 "{'filename':'other.txt','pattern':'/unsafe/','text':'pattern'},"
                 "{'filename':'other.txt','lnum':1,'text':'inside'}])")
            state = e.snapshot()
            self.assertNotIn("outside-", json.dumps(state["diagnostics"]))
            self.assertNotIn("outside-", json.dumps(state["quickfix"]))
            self.assertEqual([r["index"] for r in state["quickfix"]["items"]], [6])
            e.ex("call setqflist(repeat([g:items[0]], 80))")
            current = e.snapshot()["quickfix"]
            self.assertEqual(current["count"], 80)
            self.assertEqual([item["index"] for item in current["items"]], list(range(1, 65)))
            # A wide message hits the byte budget before the position cap.
            e.ex("call setqflist(repeat([{'bufnr':bufnr(),'lnum':1,'text':repeat('界',3000)}], 65))")
            current = e.snapshot()["quickfix"]
            self.assertLess(len(current["items"]), 64)
            self.assertEqual(len(current["items"][0]["text"]), 2048)
            data = {k: current[k] for k in ("list_id", "changedtick", "items")}
            self.assertLessEqual(len(json.dumps(data, ensure_ascii=False, separators=(',', ':')).encode()), 65536)

    def test_direct_buffer_requires_live_source_and_target_even_after_reload(self):
        e = self.query_editor()
        pick = self.buffer_pick(e)
        for field in pick:
            e.request("workbench_pick", ok=False, **{k: v for k, v in pick.items() if k != field})
        for query in ("%", "%　 ", "@other", "=other", "%other\0"):
            e.request("workbench_pick", ok=False, **dict(pick, query=query))
        for change in (dict(column=2), dict(target_name=str(e.file)), dict(target_modified=True),
                       dict(target_modified=0), dict(target_buffer=True), dict(diagnostic={})):
            e.request("workbench_pick", ok=False, **dict(pick, **change))
        e.ex("let g:workbench_state = {'remote': {'connected': v:true}}")
        e.request("workbench_pick", ok=False, **pick)
        e.ex("unlet g:workbench_state | let g:workbench_actions = ['simple_quick_open']")
        e.request("workbench_pick", ok=False, **pick)
        e.ex("let g:workbench_actions = ['simple_buffers']")
        e.request("workbench_pick", ok=False, **pick)
        e.ex("let g:workbench_actions += ['simple_quick_open'] | call popup_create('info', {})")
        e.request("workbench_pick", ok=False, **pick)
        e.ex("call popup_clear() | bwipeout other.txt | badd other.txt")
        e.request("workbench_pick", ok=False, **pick)
        source = self.source(e.snapshot())
        self.assertEqual(source, {k: pick[k] for k in source})
        self.assertFalse((self.root / "queries.marker").exists())

    def test_direct_buffer_keeps_unsaved_edits_and_never_autowrites(self):
        e = self.query_editor()
        original = e.file.read_bytes()
        e.ex("call setline(1, 'unsaved') | set nohidden autowrite | clearjumps")
        pick = self.buffer_pick(e)
        e.request("workbench_pick", ok=False, **pick)
        e.ex("set hidden | setlocal bufhidden=wipe")
        e.request("workbench_pick", ok=False, **pick)
        e.ex("setlocal bufhidden=")
        e.request("workbench_pick", **pick)
        self.assertEqual(e.snapshot()["file"], str(e.other))
        e.keys(b"\x0f")
        returned = e.state_where(lambda s: s["file"] == str(e.file))
        self.assertTrue(returned["modified"])
        self.assertEqual(returned["changedtick"], pick["changedtick"])
        self.assertEqual(e.file.read_bytes(), original)

    def test_direct_problem_rechecks_identity_and_jumps_by_utf8_byte(self):
        e = self.query_editor()
        e.ex("let g:workbench_actions += ['simple_problems']")
        e.ex("call setline(2, 'A界é🙂Z') | clearjumps")
        e.ex("call setqflist([{'bufnr': bufnr(), 'lnum': 2, 'col': 7, 'type': 'W', 'text': 'needle'}])")
        state = e.snapshot()
        source = self.source(state)
        diagnostic = {k: state["diagnostics"][0][k] for k in ("filename", "line", "column", "text", "kind")}
        pick = dict(source, query="=needle", diagnostic=diagnostic)
        for query in ("=", "=@ruff", "=needle　#F401", "=needle %", "%needle"):
            e.request("workbench_pick", ok=False, **dict(pick, query=query))
        for change in (dict(filename=str(e.other)), dict(line=1), dict(column=1),
                       dict(kind="error"), dict(text="different"), dict(column=True)):
            e.request("workbench_pick", ok=False, **dict(pick, diagnostic=dict(diagnostic, **change)))
        e.request("workbench_pick", ok=False, **dict(pick, target_buffer=source["buffer"]))
        e.ex("let g:workbench_actions = ['simple_quick_open']")
        e.request("workbench_pick", ok=False, **pick)
        e.ex("let g:workbench_actions += ['simple_problems']")
        e.request("workbench_pick", **pick)
        result = e.snapshot()
        self.assertEqual((result["line"], result["column"]), (2, 7))
        e.keys(b"\x0f")
        e.state_where(lambda s: self.source(s) == source)
        e.ex("call setqflist([{'bufnr': bufnr(), 'lnum': 2, 'col': 7, 'type': 'W', 'text': 'new'}])")
        e.request("workbench_pick", ok=False, **pick)
        self.assertEqual(self.source(e.snapshot()), source)
        self.assertFalse((self.root / "queries.marker").exists())

    def test_context_is_explicitly_projected_and_bounded(self):
        e = self.editor()
        e.ex("let g:workbench_state = {'provider': repeat('中', 100), 'root': repeat('r', 6000), 'native': v:true, 'large_file': v:true, 'git': {'head': repeat('h', 300), 'ahead': 99999999, 'behind': -3, 'added': 'bad', 'changed': 2, 'removed': 1}, 'diagnostics': {'error': 4, 'warning': 2, 'info': {}, 'hint': v:true}, 'remote': {'connected': v:true, 'label': repeat('n', 400), 'root': repeat('s', 6000)}, 'secret': 'must-not-cross'}")
        e.ex("let g:workbench_state.cycle = g:workbench_state | let g:workbench_state.Callback = function('tr')")
        state = e.snapshot()
        context = state["workbench"]
        self.assertEqual(len(context["provider"]), 64)
        self.assertEqual(len(context["root"]), 4096)
        self.assertEqual(len(context["git"]["head"]), 128)
        self.assertEqual(context["git"]["ahead"], 1_000_000)
        self.assertEqual(context["git"]["behind"], 0)
        self.assertEqual(context["git"]["added"], 0)
        self.assertEqual(context["diagnostics"], {"error": 4, "warning": 2, "info": 0, "hint": 0})
        self.assertEqual(len(context["remote"]["label"]), 256)
        self.assertEqual(len(context["remote"]["root"]), 4096)
        self.assertNotIn("must-not-cross", json.dumps(state))
        self.assertNotIn("Callback", context)
        self.assertEqual({name: context[name] for name in ("window", "buffer", "changedtick")},
                         {name: state[name] for name in ("window", "buffer", "changedtick")})

    def test_malformed_or_throwing_state_hooks_do_not_break_editing(self):
        e = self.editor()
        for value in ["[]", "'invalid'", "{'provider': 'simple', 'git': [], 'remote': 3, 'diagnostics': v:true}"]:
            e.ex("let g:workbench_state = " + value)
            state = e.snapshot()
            self.assertIsInstance(state["workbench"], dict)
        e.ex("function! VimrcWorkbenchState() abort\nthrow 'provider loading'\nendfunction")
        self.assertEqual(e.snapshot()["workbench"], {})
        e.keys("Q")
        e.request("save")
        self.assertEqual(e.file.read_text().splitlines()[0], "from-user-vimrc")

    def test_plugin_service_metadata_is_explicit_and_live_without_buffer_edits(self):
        e = self.editor()
        e.ex("let g:workbench_state = {'provider': 'simple', 'plugins': {'available': v:true, 'known': v:true, 'running': v:true, 'operation': repeat('u', 100), 'total': 9, 'completed': 4, 'installed': -3, 'updated': 2, 'errors': 99999999, 'private': 'do-not-publish'}, 'lsp': {'available': v:true, 'status': repeat('中', 400)}, 'tree': {'available': v:true, 'visible': v:true, 'root': repeat('r', 6000)}, 'statusline': {'available': v:true, 'enabled': v:false}}")
        before = e.snapshot()
        context = before['workbench']
        self.assertEqual(context['plugins'], {
            'available': True, 'known': True, 'running': True, 'operation': 'u' * 64,
            'total': 9, 'completed': 4, 'installed': 0, 'updated': 2, 'errors': 1_000_000})
        self.assertEqual(len(context['lsp']['status']), 256)
        self.assertEqual(len(context['tree']['root']), 4096)
        self.assertEqual(context['statusline'], {'available': True, 'enabled': False})
        self.assertNotIn('do-not-publish', json.dumps(before))
        e.ex("let g:workbench_state.plugins.completed = 5 | doautocmd <nomodeline> User SimplePlugStateChanged")
        progressed = lambda s: s.get('workbench', {}).get('plugins', {}).get('completed') == 5
        # ex() drains the PTY and can already receive the event on a fast
        # machine; do not wait for a second event or force a snapshot request.
        after = e.state if progressed(e.state) else e.state_where(progressed)
        self.assertEqual(before['changedtick'], after['changedtick'])
        e.ex("let g:workbench_state = {'provider': 'simple', 'plugins': [], 'lsp': 'bad', 'tree': 3, 'statusline': {'available': 1, 'enabled': 'yes'}}")
        context = e.snapshot()['workbench']
        self.assertFalse(context['plugins']['known'])
        self.assertFalse(context['plugins']['running'])
        self.assertEqual(context['statusline'], {'available': False, 'enabled': False})

    def test_unknown_stale_and_invalid_actions_cannot_reach_provider(self):
        e = self.editor()
        initial = self.source(e.snapshot())
        e.request("workbench", command="simple_files | call writefile(['bad'], 'PWNED')", ok=False, **initial)
        self.assertFalse((self.root / "PWNED").exists())
        e.ex("call setline(1, 'changed while palette was open')")
        result = e.request("workbench", command="simple_files", ok=False, **initial)
        self.assertIn("source changed", result["error"])
        current = self.source(e.snapshot())
        e.request("split", vertical=True)
        result = e.request("workbench", command="simple_files", ok=False, **current)
        self.assertIn("source changed", result["error"])
        current = self.source(e.snapshot())
        for invalid in [True, -1, "4", None]:
            request = {**current, "changedtick": invalid}
            e.request("workbench", command="simple_files", ok=False, **request)
        self.assertFalse((self.root / "workbench-actions.marker").exists())
        e.request("workbench", command="simple_files", **current)
        self.assertEqual((self.root / "workbench-actions.marker").read_text(), "simple_files\n")

    def test_cursor_bound_actions_reject_moved_and_malformed_sources(self):
        e = self.editor()
        e.ex("call setline(1, ['a中word', 'second']) | call cursor(1, 5)")
        before = e.snapshot()
        source = self.source(before)
        self.assertEqual(source["column"], 5)  # UTF-8 byte column, not character index.
        e.ex("call cursor(2, 1)")
        moved = e.snapshot()
        self.assertEqual(before["changedtick"], moved["changedtick"])
        result = e.request("workbench", command="simple_rename", ok=False, **source)
        self.assertIn("cursor changed", result["error"])
        current = self.source(moved)
        for field in ("line", "column"):
            for invalid in (True, False, 0, -1, "1", None, 1.5, [], {}):
                request = {**current, field: invalid}
                e.request("workbench", command="simple_rename", ok=False, **request)
            request = dict(current)
            del request[field]
            e.request("workbench", command="simple_rename", ok=False, **request)
        self.assertFalse((self.root / "workbench-actions.marker").exists())
        after = e.snapshot()
        for field in ("buffer", "window", "changedtick", "line", "column"):
            self.assertEqual(after[field], moved[field])
        e.request("workbench", command="simple_rename", **current)
        legacy = {key: current[key] for key in ("buffer", "window", "changedtick")}
        e.request("workbench", command="simple_files", **legacy)
        self.assertEqual((self.root / "workbench-actions.marker").read_text().splitlines(),
                         ["simple_rename", "simple_files"])

    def test_workspace_actions_use_closed_source_bound_catalog(self):
        e = self.editor()
        actions = ['simple_recent', 'simple_tree_toggle', 'simple_tree_reveal',
                   'simple_terminal_toggle', 'simple_terminal_new',
                   'simple_terminal_next', 'simple_terminal_previous',
                   'simple_implementation', 'simple_type_definition',
                   'simple_workspace_symbols', 'simple_incoming_calls',
                   'simple_outgoing_calls', 'simple_supertypes',
                   'simple_subtypes', 'simple_signature_help',
                   'simple_git_next_hunk', 'simple_git_previous_hunk', 'simple_git_stage_hunk',
                   'simple_git_undo_hunk', 'simple_git_blame', 'simple_git_blame_line', 'simple_git_history',
                   'simple_plugin_status', 'simple_plugin_check', 'simple_plugin_install',
                   'simple_plugin_update', 'simple_plugin_stop', 'simple_plugin_diff',
                   'simple_plugin_profile', 'simple_plugin_health', 'simple_lsp_status',
                   'simple_lsp_restart', 'simple_lsp_log', 'simple_tree_refresh',
                   'simple_statusline_toggle', 'simple_statusline_health']
        e.ex('let g:workbench_actions = ' + str(actions))
        source = self.source(e.snapshot())
        for action in actions:
            e.request('workbench', command=action, **source)
        self.assertEqual((self.root / 'workbench-actions.marker').read_text().splitlines(), actions)
        # The workspace extension must not become a generic terminal command
        # or destructive session control transport.
        for action in ['simple_terminal_kill', 'simple_terminal_send', 'simple_tree_delete']:
            e.request('workbench', command=action, ok=False, **source)
        self.assertEqual((self.root / 'workbench-actions.marker').read_text().splitlines(), actions)

    def test_semantic_provider_precedence_preserves_typed_rename(self):
        e = self.editor(plugin=True)
        for action in ["definition", "hover", "references", "format"]:
            e.request(action)
        self.assertEqual((self.root / "workbench-actions.marker").read_text().splitlines(),
                         ["definition", "hover", "references", "format"])
        # SimpleCC's prompt cannot consume Rename{name}. The original provider
        # still receives that exact text, without an ignored rename payload.
        e.request("rename", name="fromNativeDialog")
        self.assertEqual((self.root / "rename.marker").read_text(), "fromNativeDialog\n")
        e.request("workbench", command="simple_rename", **self.source(e.snapshot()))
        self.assertEqual((self.root / "workbench-actions.marker").read_text().splitlines()[-1], "simple_rename")
        e.ex("let g:workbench_actions = []")
        e.request("hover")
        self.assertEqual((self.root / "hover.marker").read_text(), "hover\n")

    def test_action_failure_is_reported_without_losing_bridge(self):
        e = self.editor()
        self.assertTrue(e.gui_frame()['supported'])
        e.ex("function! VimrcWorkbenchAction(action) abort\nthrow 'plugin not ready'\nendfunction")
        result = e.request("workbench", command="simple_files", ok=False, **self.source(e.snapshot()))
        self.assertIn("plugin not ready", result["error"])
        self.assertIsInstance(e.snapshot()["buffers"], list)
        self.assertTrue(e.gui_frame()['supported'], 'failed hooks must restore native painting')

    def test_diagnostic_hook_projects_current_source_and_preserves_user_lists(self):
        e = self.editor()
        e.ex("call setqflist([{'filename': expand('%:p'), 'lnum': 2, 'col': 3, 'text': 'shared', 'type': 'W'}])")
        e.ex("let g:workbench_diagnostics = {'items': [{'line': 2, 'column': 3, 'text': 'shared', 'kind': 'warning'}, {'line': 1, 'column': 4, 'text': 'cached problem', 'kind': 'hint', 'filename': '/unrelated/private-file', 'Callback': function('tr')}], 'total': 2}")
        e.ex("let g:workbench_diagnostics.items[1].cycle = g:workbench_diagnostics")
        state = e.snapshot()
        self.assertEqual(len(state['diagnostics']), 2, 'quickfix/provider duplicates merge')
        row = next(row for row in state['diagnostics'] if row['text'] == 'cached problem')
        self.assertEqual(row, {'filename': str(e.file), 'line': 1, 'column': 4,
                               'text': 'cached problem', 'kind': 'hint', 'column_kind': 'byte'})
        self.assertEqual(state['quickfix']['count'], 1)
        self.assertFalse(state['diagnostics_truncated'])
        self.assertNotIn('private-file', json.dumps(state))
        # Changes to cached rows (including provider removal/reload) are visible
        # without a buffer edit or an explicit location-list publication.
        tick = state['changedtick']
        e.ex("let g:workbench_diagnostics = {}")
        cleared = e.snapshot()
        self.assertEqual(cleared['changedtick'], tick)
        self.assertEqual([row['text'] for row in cleared['diagnostics']], ['shared'])

    def test_diagnostic_hook_is_bounded_and_reports_provider_omissions(self):
        e = self.editor()
        e.ex("let g:workbench_diagnostics = {'items': map(range(300), {_, n -> {'line': n + 1, 'column': 1, 'text': 'cached', 'kind': 'error'}}), 'total': 350}")
        state = e.snapshot()
        self.assertEqual(len(state['diagnostics']), 256)
        self.assertTrue(state['diagnostics_truncated'])
        self.assertEqual(state['diagnostics_omitted'], 94)
        e.ex("let g:workbench_diagnostics.total = 99999999")
        self.assertEqual(e.snapshot()['diagnostics_omitted'], 1_000_000 - 256)
        e.ex("let g:workbench_diagnostics = {'items': [{'line': 1, 'column': 1, 'text': repeat('中', 3000), 'kind': 'error'}]}")
        self.assertEqual(len(e.snapshot()['diagnostics'][0]['text']), 2048)

    def test_invalid_or_throwing_diagnostic_hooks_expire_rows_without_breaking_vim(self):
        e = self.editor()
        e.ex("let g:workbench_diagnostics = {'items': [{'line': 1, 'column': 1, 'text': 'first', 'kind': 'error'}]}")
        self.assertEqual(len(e.snapshot()['diagnostics']), 1)
        for value in ["[]", "{'items': 3}",
                      "{'items': [v:null, [], {'line': v:true, 'column': 1, 'text': 'bad', 'kind': 'error'}, {'line': 1, 'column': 0, 'text': 'bad', 'kind': 'hint'}, {'line': 1, 'column': 1, 'text': {}, 'kind': 'info'}, {'line': 1, 'column': 1, 'text': 'bad', 'kind': 'unknown'}]}"]:
            e.ex('let g:workbench_diagnostics = ' + value)
            state = e.snapshot()
            self.assertEqual(state['diagnostics'], [])
            self.assertEqual(state['diagnostics_omitted'], 0)
        e.ex("function! VimrcWorkbenchDiagnostics() abort\nthrow 'provider reloading'\nendfunction")
        self.assertEqual(e.snapshot()['diagnostics'], [])
        e.ex('delfunction VimrcWorkbenchDiagnostics')
        self.assertEqual(e.snapshot()['diagnostics'], [])
        e.keys('Q')
        e.request('save')
        self.assertEqual(e.file.read_text().splitlines()[0], 'from-user-vimrc')

    def test_blocking_provider_retires_native_overlay_before_waiting_for_keys(self):
        e = self.editor()
        e.ex("function! VimrcWorkbenchAction(action) abort\nlet g:provider_key = getcharstr()\nendfunction")
        self.assertTrue(e.gui_frame()['supported'])
        source = self.source(e.snapshot())
        request_id = e.next_id
        e.next_id += 1
        e.send({'id': request_id, 'action': 'workbench', 'command': 'simple_files', **source})
        frame = e.wait(lambda m: m.get('event') == 'render' and not m.get('supported', False))
        self.assertIn('workbench', frame['fallback_reason'])
        refused = e.request('open', path=str(e.other), ok=False)
        self.assertIn('waiting for input', refused['error'])
        e.request('save', ok=False)
        e.keys(b'x')
        self.assertTrue(e.wait(lambda m: m.get('event') == 'response' and m.get('id') == request_id)['ok'])
        restored = e.wait(lambda m: m.get('event') == 'render' and m.get('supported')
                          and m['revision'] > frame['revision'])
        self.assertEqual(restored['buffer'], source['buffer'])
        self.assertEqual(e.snapshot()['changedtick'], source['changedtick'])

    def test_exit_notifies_once_even_if_user_lifecycle_hook_throws(self):
        e = self.editor()
        e.ex("autocmd User JTermVim9Disconnected throw 'optional shutdown observer failed'")
        e.request("quit")
        e.process.wait(timeout=3)
        self.assertEqual((self.root / "workbench-disconnected.marker").read_text(), "v:false\n0\n0\nv:false\n")


if __name__ == "__main__":
    unittest.main(verbosity=2)
