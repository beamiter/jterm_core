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
COLUMNS = {'default': [4, 4, 3, 3, 3, 10, 2, 3, 3, 3],
           'vte': [4, 4, 5, 3, 2, 54, 2, 2, 7, 9]}


def responses(profile):
    return dict(grid=[80, 24], rows=[
        dict(name=name, text=text, raw=f'\x1b[3;{col}R'.encode().hex())
        for (name, text, _, _), col in zip(PANEL['COLUMNS'], COLUMNS[profile])])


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
