"""Exercise PTY reports and worker failures without starting a desktop."""
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

SCRIPT = Path(__file__).with_name('family-unicode.py').resolve()
PANEL = runpy.run_path(str(SCRIPT))
COLUMNS = {'default': [4, 4, 3, 3, 3, 10, 2, 3, 3, 3, 9, 10, 13, 42, 44],
           'vte': [4, 4, 5, 3, 2, 54, 2, 2, 7, 9, 8, 9, 16, 30, 32]}


def responses(profile):
    return dict(grid=[80, 24], rows=[
        dict(name=name, text=text, raw=f'\x1b[3;{col}R'.encode().hex())
        for (name, text, _, _), col in zip(PANEL['COLUMNS'], COLUMNS[profile])])


def edge_responses(profile):
    # Deliberately narrower than the default suite and only two rows high.
    clear = b'\x1b[?7h\x1b[1;1H\x1b[2K\x1b[2;1H\x1b[2K'
    last, first = clear + b'\x1b[1;17H', clear + b'\x1b[1;1H'
    default = profile == 'default'
    rows = []
    for name, start, text, reply in (
        ('edge-vs15', last, '⌚\ufe0eX', b'\x1b[2;2R' if default else b'\x1b[2;4R'),
        ('edge-wide', last, '⌚X', b'\x1b[2;4R'),
        ('interior-vs15', first, '⌚\ufe0eX', b'\x1b[1;3R' if default else b'\x1b[1;4R'),
    ):
        rows.append(dict(name=name, text=text, raw=reply.hex(),
                         request=(start + text.encode() + b'\x1b[6n').hex()))
    return dict(grid=[17, 2], rows=rows)


def growth_responses(profile):
    clear = b'\x1b[?7h\x1b[1;1H\x1b[2K\x1b[2;1H\x1b[2K'
    last, first = clear + b'\x1b[1;8H', clear + b'\x1b[1;1H'
    wide = profile == 'default'
    rows = []
    for name, start, text, reply in (
        ('edge-vs16', last, '✈\ufe0fX', b'\x1b[2;4R' if wide else b'\x1b[2;2R'),
        ('edge-narrow', last, '✈X', b'\x1b[2;2R'),
        ('interior-vs16', first, '✈\ufe0fX', b'\x1b[1;4R' if wide else b'\x1b[1;3R'),
        ('edge-emoji-keycap', last, '1\ufe0f\u20e3X', b'\x1b[2;4R' if wide else b'\x1b[2;2R'),
        ('edge-bare-keycap', last, '1\u20e3X', b'\x1b[2;2R'),
    ):
        rows.append(dict(name=name, text=text, raw=reply.hex(),
                         request=(start + text.encode() + b'\x1b[6n').hex()))
    return dict(grid=[8, 2], rows=rows)


class FamilyUnicode(unittest.TestCase):
    def test_profiles_clear_both_native_overrides_for_every_app(self):
        stale = dict(EMBER_EXPERIMENTAL_NATIVE_GRAPHEMES='0', FROST_NATIVE_GRAPHEME_PROFILE='off',
                     WAYLAND_DISPLAY='wayland-1', JTERM_UNICODE_PROFILE='vte')
        for app in PANEL['APPS']:
            for profile in COLUMNS:
                with self.subTest(app=app, profile=profile), tempfile.TemporaryDirectory() as tmp:
                    folder = Path(tmp)
                    with patch.dict(os.environ, stale):
                        env = PANEL['environment'](folder, profile)
                    cmd = PANEL['FAMILY']['launch'](app, SCRIPT, folder, env, ['probe', 'two words'])
                    self.assertEqual(cmd[0], str(SCRIPT))
                    self.assertEqual(set(stale) & env.keys(),
                                     {'JTERM_UNICODE_PROFILE'} if profile == 'vte' else set())
                    self.assertEqual(env.get('JTERM_UNICODE_PROFILE'), 'vte' if profile == 'vte' else None)
                    self.assertEqual(Path(env['HOME']).parent, folder)

    def test_wait_for_layout_before_reading_the_grid(self):
        initial, final = os.terminal_size((80, 24)), os.terminal_size((96, 30))
        query = Mock(return_value=b'\x1b[1;1R')
        with (patch.dict(PANEL['startup_grid'].__globals__, query=query),
              patch('os.get_terminal_size', side_effect=[initial, final, final, final]),
              patch('time.sleep')):
            self.assertEqual(PANEL['startup_grid'](), final)
            self.assertEqual(query.call_count, 2)
            query.return_value = b'\x1b[1;2R'
            with self.assertRaisesRegex(RuntimeError, 'invalid startup cursor'):
                PANEL['startup_grid']()

    def test_fragmented_report_and_timed_out_partial_bytes(self):
        payload = b'\r\x1b[2KABC\x1b[6n'
        with (patch('os.write', return_value=len(payload)) as write,
              patch('os.read', side_effect=[b'\x1b[3;', b'4R', b'\x1b[']),
              patch('select.select', side_effect=[([0], [], [])] * 3 + [([], [], [])])):
            self.assertEqual(PANEL['query']('ABC'), b'\x1b[3;4R')
            write.assert_called_once_with(1, payload)
            self.assertEqual(PANEL['query']('ABC'), b'\x1b[')

    def test_consecutive_keycaps_and_marked_space_rep(self):
        run = '中文 '.encode() + b''.join(bytes([base]) + b'\xef\xb8\x8f\xe2\x83\xa3 '
                                          for base in b'0123456789#*')
        probes = PANEL['cases'](55, None)[-2:]
        for (name, text, _, _, _), payload in zip(probes, (run, run + b'\xcc\x81\x1b[2b')):
            send = Mock()
            with self.subTest(probe=name), patch.dict(PANEL['query'].__globals__, query_bytes=send):
                PANEL['query'](text)
                send.assert_called_once_with(b'\r\x1b[2K' + payload + b'\x1b[6n')
        for profile in COLUMNS:
            data = responses(profile)
            # A terminal that drops REP stops at the same column as the first run.
            data['rows'][-1]['raw'] = data['rows'][-2]['raw']
            result = dict(errors=[], rows=[])
            PANEL['check'](data, profile, result)
            before, after = COLUMNS[profile][-2:]
            self.assertEqual(result['errors'], [f'keycaps-marked-rep: column {before}, expected {after}'])

    def test_margin_waits_for_two_matching_parser_and_pty_sizes(self):
        initial, final = os.terminal_size((100, 30)), os.terminal_size((105, 34))
        # The parser switches first, then the PTY catches up.
        query = Mock(side_effect=[b'\x1b[30;100R'] + [b'\x1b[34;105R'] * 3)
        with (patch.dict(PANEL['startup_grid'].__globals__, query=Mock(return_value=b'\x1b[1;1R'),
                         query_bytes=query),
              patch('os.get_terminal_size', side_effect=[initial] * 5 + [final] * 6),
              patch('time.sleep')):
            self.assertEqual(PANEL['startup_grid'](right_edge=True), final)
            self.assertEqual(query.call_count, 4)
        for raw in (b'', b'\x1b[0;10R', b'\x1b[30;100'):
            with (patch.dict(PANEL['startup_grid'].__globals__, query=Mock(return_value=b'\x1b[1;1R'),
                             query_bytes=Mock(return_value=raw)),
                  patch('os.get_terminal_size', return_value=final), patch('time.sleep')):
                with self.assertRaisesRegex(RuntimeError, 'invalid startup grid'):
                    PANEL['startup_grid'](right_edge=True)

    def test_right_edge_witness_waits_for_two_rows_and_preserves_raw_requests(self):
        data = edge_responses('default')
        one, two = os.terminal_size((17, 1)), os.terminal_size((17, 2))
        replies = [bytes.fromhex(row['raw']) for row in data['rows']]
        send = Mock(side_effect=[b'\x1b[2;17R'] * 2 + replies)
        with (tempfile.TemporaryDirectory() as tmp, patch('os.isatty', return_value=True),
              patch('os.tcgetpgrp', return_value=os.getpgrp()), patch('termios.tcgetattr'),
              patch('termios.tcsetattr'), patch('tty.setraw'), patch('time.sleep'),
              patch('os.get_terminal_size', side_effect=[one, one] + [two] * 9),
              patch.dict(PANEL['witness'].__globals__, query=Mock(return_value=b'\x1b[1;1R'),
                         query_bytes=send)):
            PANEL['witness'](Path(tmp), right_edge=True)
            self.assertEqual(json.loads((Path(tmp) / 'ready.json').read_text()), data)
            self.assertEqual([call.args[0].hex() for call in send.call_args_list],
                             [b'\x1b[9999;9999H\x1b[6n\x1b[H'.hex()] * 2 +
                             [row['request'] for row in data['rows']])
        result = dict(errors=[], rows=[])
        PANEL['check'](data, 'default', result, right_edge=True)
        self.assertEqual(result['errors'], [])
        self.assertTrue(all(row['ok'] for row in result['rows']))

    def test_margin_does_not_retry_initial_payload_after_resize(self):
        query = Mock(return_value=b'\x1b[1;103R')
        with (tempfile.TemporaryDirectory() as tmp, patch('os.isatty', return_value=True),
              patch('os.tcgetpgrp', return_value=os.getpgrp()), patch('termios.tcgetattr'),
              patch('termios.tcsetattr'), patch('tty.setraw'), patch('time.sleep'),
              patch('os.get_terminal_size', return_value=os.terminal_size((105, 34))),
              patch.dict(PANEL['witness'].__globals__, query_bytes=query,
                         startup_grid=Mock(return_value=os.terminal_size((100, 30))))):
            PANEL['witness'](Path(tmp), right_edge=True)
            data = json.loads((Path(tmp) / 'ready.json').read_text())
        self.assertEqual(data['error'], 'PTY resized during probe')
        self.assertEqual([row['raw'] for row in data['rows']], [b'\x1b[1;103R'.hex()])
        query.assert_called_once()

    def test_right_edge_rejects_changed_row_payload_request_and_incomplete_reports(self):
        for change in (
            lambda d: d['rows'][0].update(raw=b'\x1b[1;2R'.hex()),
            lambda d: d['rows'][1].update(raw=b'\x1b[2;4'.hex()),
            lambda d: d['rows'][2].update(raw=b'\x1b[1;4R'.hex(), expected=[1, 4]),
            lambda d: d['rows'][0].update(text='⌚X'),
            lambda d: d['rows'][1].pop('request'),
            lambda d: d.update(grid=[18, 2]),
            lambda d: d.update(grid=[17, 1]),
            lambda d: d['rows'].pop(),
        ):
            data = edge_responses('default')
            change(data)
            result = dict(errors=[], rows=[])
            PANEL['check'](data, 'default', result, right_edge=True)
            self.assertTrue(result['errors'], data)

    def test_right_edge_cli_propagates_mode_and_keeps_failure_and_controls(self):
        def worker(app, binary, profile, folder, *, right_edge):
            self.assertTrue(right_edge)
            data = edge_responses(profile)
            if profile == 'default':
                data['rows'][0]['raw'] = b'\x1b[2;3R'.hex()
            folder.mkdir()
            PANEL['save'](folder / 'ready.json', data)
            PANEL['save'](folder / 'teardown.json', dict(remaining=[]))
            return 0

        def simulate(command, **kwargs):
            code = PANEL['main'](command[command.index('--single'):])
            return subprocess.CompletedProcess(command, code)

        with (tempfile.TemporaryDirectory() as tmp, patch('subprocess.run', side_effect=simulate),
              patch.dict(PANEL['main'].__globals__, worker=worker), patch('builtins.print')):
            out = Path(tmp) / 'run'
            code = PANEL['main'](['--right-edge', '--output', str(out), 'frost=/bin/sh'])
            self.assertEqual(code, 1)
            default, vte = json.loads((out / 'summary.json').read_text())
            self.assertFalse(default['ok'])
            self.assertEqual(default['coordinates'], [[2, 3], [2, 4], [1, 3]])
            self.assertTrue(vte['ok'])
            self.assertEqual(vte['coordinates'], [[2, 4], [2, 4], [1, 4]])
            receipt = json.loads((out / 'frost-default' / 'receipt.json').read_text())
            self.assertEqual([r['ok'] for r in receipt['rows']], [False, True, True])
            self.assertEqual(receipt['rows'][0]['raw'], b'\x1b[2;3R'.hex())
            self.assertEqual(receipt['rows'][0]['expected_raw'], b'\x1b[2;2R'.hex())

    def test_growth_cli_runs_both_profiles_through_the_margin_witness(self):
        def simulate(command, **kwargs):
            code = PANEL['main'](command[command.index('--single'):])
            return subprocess.CompletedProcess(command, code)

        def launch(app, binary, folder, env, witness):
            self.assertEqual(witness[-2], 'witness-edge-growth')
            data = growth_responses(env.get('JTERM_UNICODE_PROFILE', 'default'))
            grid = os.terminal_size(data['grid'])
            replies = [bytes.fromhex(row['raw']) for row in data['rows']]
            send = Mock(side_effect=[b'\x1b[2;8R'] * 2 + replies)
            with (patch('os.isatty', return_value=True), patch('os.tcgetpgrp', return_value=os.getpgrp()),
                  patch('termios.tcgetattr'), patch('termios.tcsetattr'), patch('tty.setraw'),
                  patch('time.sleep'), patch('os.get_terminal_size', return_value=grid),
                  patch.dict(PANEL['witness'].__globals__, query=Mock(return_value=b'\x1b[1;1R'),
                             query_bytes=send)):
                PANEL['witness'](folder, right_edge=PANEL['WITNESS_MODES'][witness[-2]])
            self.assertEqual(json.loads((folder / 'ready.json').read_text()), data)
            self.assertEqual([call.args[0].hex() for call in send.call_args_list],
                             [b'\x1b[9999;9999H\x1b[6n\x1b[H'.hex()] * 2 +
                             [row['request'] for row in data['rows']])
            return [str(binary)]

        with (tempfile.TemporaryDirectory() as tmp, patch.object(sys, 'argv', [str(SCRIPT)]),
              patch.dict(PANEL['HELPERS'], owned_child_pids=lambda: [], enable_subreaper=Mock(),
                         reap_owned_helpers=lambda: dict(remaining=[])),
              patch.dict(PANEL['FAMILY'], launch=launch), patch('subprocess.Popen'),
              patch('subprocess.run', side_effect=simulate), patch('builtins.print')):
            out = Path(tmp) / 'run'
            args = ['--right-edge-growth', '--output', str(out), 'anvil=/bin/sh']
            with patch('sys.stderr'), self.assertRaises(SystemExit):
                PANEL['main'](['--right-edge', *args])
            self.assertEqual(PANEL['main'](args), 0)
            default, vte = json.loads((out / 'summary.json').read_text())
            self.assertEqual(default['coordinates'], [[2, 4], [2, 2], [1, 4], [2, 4], [2, 2]])
            self.assertEqual(vte['coordinates'], [[2, 2], [2, 2], [1, 3], [2, 2], [2, 2]])

    def test_growth_rejects_scalar_widths_in_default_and_wrong_request(self):
        data = growth_responses('vte')
        result = dict(errors=[], rows=[])
        PANEL['check'](data, 'default', result, right_edge='vs16')
        self.assertEqual([row['ok'] for row in result['rows']], [False, True, False, False, True])
        data['rows'][3]['request'] = data['rows'][4]['request']
        result = dict(errors=[], rows=[])
        PANEL['check'](data, 'vte', result, right_edge='vs16')
        self.assertEqual(result['errors'], ['edge-emoji-keycap: missing or different request'])

    def test_rejects_incomplete_changed_or_malformed_observations(self):
        for change in (
            lambda data: data['rows'].pop(),
            lambda data: data['rows'].reverse(),
            lambda data: data['rows'][2].update(raw=b'\x1b[3;5R'.hex(), expected=5, column=5),
            lambda data: data['rows'][0].update(raw=b'\x1b[0;4R'.hex()),
            lambda data: data['rows'][1].update(raw=b'\x1b[4;4R'.hex()),
            lambda data: data['rows'][2].update(raw=b'\x1b[3;3Rjunk'.hex()),
            lambda data: data.update(grid=[54, 20]),
            lambda data: data.update(error='resize'),
        ):
            data = responses('default')
            change(data)
            result = dict(errors=[], rows=[])
            PANEL['check'](data, 'default', result)
            self.assertTrue(result['errors'], data)

    def test_batch_retains_launch_and_cleanup_failures_and_continues(self):
        def simulate(command, **kwargs):
            folder = Path(command[command.index('--output') + 1])
            profile = command[command.index('--profile') + 1]
            if folder.name == 'ember-default':
                raise FileNotFoundError('xvfb-run')
            folder.mkdir()
            PANEL['save'](folder / 'ready.json', responses(profile))
            remaining = [42] if folder.name == 'frost-default' else []
            PANEL['save'](folder / 'teardown.json', dict(remaining=remaining))
            return subprocess.CompletedProcess(command, int(folder.name == 'ember-vte'))

        with (tempfile.TemporaryDirectory() as tmp, patch('subprocess.run', side_effect=simulate),
              patch('builtins.print')):
            out = Path(tmp) / 'run'
            code = PANEL['main'](['--output', str(out), *(app + '=/bin/sh' for app in PANEL['APPS'])])
            self.assertEqual(code, 1)
            summary = json.loads((out / 'summary.json').read_text())
            self.assertEqual(len(summary), 10)
            for row in summary:
                name = f"{row['app']}-{row['profile']}"
                receipt = json.loads((out / name / 'receipt.json').read_text())
                self.assertEqual(row['ok'], name not in ('ember-default', 'ember-vte', 'frost-default'))
                self.assertEqual(row['ok'], not receipt['errors'])
                if name != 'ember-default':
                    self.assertEqual(row['columns'], COLUMNS[row['profile']])
                    self.assertEqual(receipt['rows'][-1]['raw'], responses(row['profile'])['rows'][-1]['raw'])

    def test_rejects_a_binary_changed_during_valid_cursor_reports(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            app = root / 'ember'
            app.write_bytes(b'incomplete')

            def finish_copy(command, **kwargs):
                folder = Path(command[command.index('--output') + 1])
                folder.mkdir()
                PANEL['save'](folder / 'ready.json', responses(command[command.index('--profile') + 1]))
                PANEL['save'](folder / 'teardown.json', dict(remaining=[]))
                app.write_bytes(b'completed')
                return subprocess.CompletedProcess(command, 0)

            with patch('subprocess.run', side_effect=finish_copy):
                report = PANEL['trial']('ember', app, 'default', root)
            self.assertFalse(report['ok'])
            self.assertIn('binary changed during trial', report['errors'])
            self.assertNotEqual(report['sha256'], report['sha256_after'])
            self.assertEqual([r['column'] for r in report['rows']], COLUMNS['default'])
            with patch('subprocess.run', side_effect=finish_copy):
                second = PANEL['trial']('ember', app, 'vte', root, expected_sha256=report['sha256'])
            self.assertFalse(second['ok'])
            self.assertEqual(second['errors'], ['binary changed between profiles'])
            self.assertEqual(second['sha256'], second['sha256_after'])

    def test_timeout_waits_for_host_before_reaping_adopted_children(self):
        proc = Mock()
        proc.poll.return_value = None
        proc.wait.side_effect = [subprocess.TimeoutExpired('app', 4), 0]

        def reap():
            proc.kill.assert_called_once()
            self.assertEqual(proc.wait.call_count, 2)
            return dict(remaining=[])

        with (tempfile.TemporaryDirectory() as tmp, patch.object(sys, 'argv', [str(SCRIPT)]),
              patch.dict(PANEL['HELPERS'], owned_child_pids=lambda: [], enable_subreaper=Mock(),
                         reap_owned_helpers=reap), patch('subprocess.Popen', return_value=proc),
              patch('time.monotonic', side_effect=[0, 121])):
            out = Path(tmp) / 'run'
            with self.assertRaises(TimeoutError):
                PANEL['worker']('anvil', Path('/bin/sh'), 'vte', out)
            proc.terminate.assert_called_once()
            self.assertEqual(json.loads((out / 'teardown.json').read_text()), dict(remaining=[]))

    def test_rejects_unrelated_children_and_invalid_arguments(self):
        with (tempfile.TemporaryDirectory() as tmp, patch.object(sys, 'argv', [str(SCRIPT)]),
              patch.dict(PANEL['HELPERS'], owned_child_pids=lambda: [99], reap_owned_helpers=Mock()),
              patch('sys.stderr'), patch('subprocess.run') as launch):
            out = Path(tmp) / 'new'
            with self.assertRaises(RuntimeError):
                PANEL['worker']('anvil', Path('/bin/sh'), 'vte', out)
            PANEL['HELPERS']['reap_owned_helpers'].assert_not_called()
            for args in (['kitty=/bin/sh'], ['ember.foo=/bin/sh'], ['anvil=/no/such/bin'],
                         ['forge=/bin/sh'] * 2, ['--profile', 'other', 'frost=/bin/sh']):
                with self.assertRaises(SystemExit):
                    PANEL['main'](['--output', str(out), *args])
            with self.assertRaises(SystemExit):
                PANEL['main'](['--output', tmp, 'frost=/bin/sh'])
            launch.assert_not_called()


if __name__ == '__main__':
    unittest.main()
