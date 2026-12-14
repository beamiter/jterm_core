#!/usr/bin/env python3
"""Verify synthetic native receipts without starting a terminal or a display."""
import json
import contextlib
import io
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import native_matrix as matrix


def save(path, value):
    path.write_text(json.dumps(value), encoding='utf-8')


class NativeMatrixTests(unittest.TestCase):
    def capture(self, group, mode='block'):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        self.pty = root / 'pty'
        self.pty.mkdir()
        save(self.pty / 'pty.json', dict(pid=42, pgrp=42, foreground_pgrp=42))
        backend, suite = matrix.GROUPS[group]
        self.group = root, 'ember', mode, backend, suite
        driver = matrix.driver
        suites = (suite,) if suite else driver.SUITES
        oracle = driver.digest(matrix.DRIVER)
        self.report = dict(app='ember', mode=mode, status='passed', binary_sha256='a' * 64,
                           display='private Sway' if backend == 'wayland' else 'private Xvfb',
                           passed=[], refusal_wait_ms={}, vector_sha256={
                               name: oracle if name in driver.LOCAL_SUITES else
                               driver.digest(driver.ORACLES / f'keyboard_{name}.py') for name in suites})
        if backend == 'wayland':
            (root / 'keyboard.xkb').write_bytes(b'test mapping')
            self.report.update(keyboard_sha256='b' * 64, keymap_sha256=driver.digest(root / 'keyboard.xkb'))
        if suite == 'ime':
            self.report['ime_sha256'] = 'c' * 64
            (self.pty / 'ime').mkdir()
            for stage in ('connected', 'start', 'preedit', 'commit', 'committed'):
                (self.pty / 'ime' / stage).touch()
        self.rows = {}
        for i, vector in enumerate(driver.vectors(suites, 'ember')):
            name, reply = vector['id'], vector['reply'].hex()
            row = dict(id=name, case=i, status='passed', oracle_sha256=oracle,
                       setup_hex=vector['setup'].hex(), actual_query_hex=reply, expected_query_hex=reply)
            if 'hold' in vector:
                press, repeat, release = vector['repeat_records']
                row.update(repeat_count=2, actual_input_hex=(press + repeat * 2 + release).hex())
                save(self.pty / f'repeat-{i:02d}.json', {'prefix': (press + repeat).hex()})
            else:
                row['actual_input_hex'] = row['expected_input_hex'] = vector['expected'].hex()
            if 'clipboard' in vector:
                row['raw_foreground'] = True
                (self.pty / f'raw-{i}').touch()
                if vector.get('wait_for_refusal'):
                    self.report['refusal_wait_ms'][name] = 4100
            if name == 'wayland-ime-commit':
                row['preedit_quiet_ms'] = 400
            self.report['passed'].append(name)
            self.rows[name] = row
        self.result = dict(status='passed', profile=f'ember {mode} / {backend}', oracle_sha256=oracle,
                           witness_sha256=driver.digest(driver.ORACLES / 'keyboard_protocol.py'),
                           cases=list(self.rows.values()))

    def verify(self, hashes=None):
        save(self.pty.parent / 'report.json', self.report)
        save(self.pty / 'result.json', self.result)
        for i, row in enumerate(self.rows.values()):
            save(self.pty / f'case-{i:02d}.json', row)
        return matrix.verify_group(*self.group, {} if hashes is None else hashes)

    def test_complete_groups_share_binary_and_client_hashes(self):
        hashes = {}
        for group in matrix.GROUPS:
            with self.subTest(group=group):
                self.capture(group)
                self.assertEqual(self.verify(hashes), len(self.rows))
        self.assertEqual(set(hashes), {'ember', 'native-keyboard', 'keymap', 'native-ime-client'})

    def test_all_presentations_require_matching_receipt_and_witness_modes(self):
        for mode in matrix.PRESENTATIONS:
            with self.subTest(mode=mode):
                self.capture('x11-paste', mode)
                self.assertEqual(self.verify(), len(self.rows))
                self.report['mode'] = 'wrong'
                with self.assertRaisesRegex(ValueError, 'wrong application or mode'):
                    self.verify()
                self.report['mode'] = mode
                self.result['profile'] = 'ember wrong / x11'
                with self.assertRaisesRegex(ValueError, 'wrong witness profile'):
                    self.verify()

    def test_matrix_mode_selection_preserves_defaults_and_deduplicates(self):
        for options, expected in (([], matrix.MODES),
                                  (['--mode', 'shell', '--mode', 'unified', '--mode', 'shell'],
                                   ('shell', 'unified')),
                                  ([item for mode in matrix.PRESENTATIONS for item in ('--mode', mode)],
                                   matrix.PRESENTATIONS)):
            with self.subTest(options=options):
                calls = []

                def verify(root, app, mode, backend, suite, hashes):
                    calls.append((root.name, mode, backend, suite))
                    hashes[app] = 'a' * 64
                    return 1

                with patch.object(matrix, 'verify_group', side_effect=verify), contextlib.redirect_stdout(io.StringIO()):
                    matrix.main(['verify', '/unused', '--app', 'ember', *options])
                self.assertEqual(calls, [(f'ember-{mode}-{label}-checked', mode, backend, suite)
                                         for mode in expected
                                         for label, (backend, suite) in matrix.GROUPS.items()])

    def test_matrix_rejects_unknown_mode(self):
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as raised:
            matrix.main(['verify', '/unused', '--mode', 'unknown'])
        self.assertEqual(raised.exception.code, 2)

    def test_changed_binary_or_keymap(self):
        self.capture('wayland')
        with self.assertRaisesRegex(ValueError, 'ember changed'):
            self.verify({'ember': 'd' * 64})
        (self.pty.parent / 'keyboard.xkb').write_bytes(b'replaced')
        with self.assertRaisesRegex(ValueError, 'keyboard map changed'):
            self.verify()

    def test_incomplete_capture_cannot_certify_itself(self):
        self.capture('x11-guard')
        self.report['binary_sha256'] = ''
        with self.assertRaisesRegex(ValueError, 'digest invalid'):
            self.verify()
        self.report['binary_sha256'] = 'a' * 64
        self.rows['guard-empty']['raw_foreground'] = 'false'
        with self.assertRaisesRegex(ValueError, 'raw PTY proof'):
            self.verify()
        self.rows['guard-empty']['raw_foreground'] = True
        self.result['cases'].pop()
        with self.assertRaisesRegex(ValueError, 'case count'):
            self.verify()

    def test_individual_record_must_match_summary(self):
        self.capture('x11-paste')
        self.result['cases'][0] = dict(self.result['cases'][0], actual_input_hex='00')
        with self.assertRaisesRegex(ValueError, 'individual record'):
            self.verify()

    def test_guard_rejects_leaked_return_even_if_both_records_agree(self):
        self.capture('x11-guard')
        row = self.rows['guard-empty']
        row['actual_input_hex'] = '0d'
        with self.assertRaisesRegex(ValueError, 'PTY bytes differ'):
            self.verify()
        row['expected_input_hex'] = '0d'
        with self.assertRaisesRegex(ValueError, 'expected bytes changed'):
            self.verify()

    def test_guard_needs_full_observation_and_raw_foreground_proof(self):
        self.capture('wayland-guard')
        self.report['refusal_wait_ms']['guard-empty'] = 4099
        with self.assertRaisesRegex(ValueError, 'insufficient observation'):
            self.verify()
        self.report['refusal_wait_ms']['guard-empty'] = 4100
        raw = self.pty / f"raw-{self.rows['guard-empty']['case']}"
        raw.unlink()
        with self.assertRaisesRegex(ValueError, 'raw PTY proof'):
            self.verify()
        raw.touch()
        save(self.pty / 'pty.json', dict(pid=42, pgrp=42, foreground_pgrp=43))
        with self.assertRaisesRegex(ValueError, 'not in the foreground'):
            self.verify()

    def test_repeat_requires_handshake_and_exact_count(self):
        self.capture('x11')
        row = self.rows['text-repeat-stays-text']
        row['repeat_count'] = 1
        with self.assertRaisesRegex(ValueError, 'PTY bytes differ'):
            self.verify()
        row['repeat_count'] = 2
        save(self.pty / f"repeat-{row['case']:02d}.json", {'prefix': '61'})
        with self.assertRaisesRegex(ValueError, 'repeat handshake'):
            self.verify()

    def test_ime_needs_all_stages_and_silent_preedit(self):
        self.capture('ime')
        self.rows['wayland-ime-commit']['premature_hex'] = '61'
        with self.assertRaisesRegex(ValueError, 'preedit escaped'):
            self.verify()
        del self.rows['wayland-ime-commit']['premature_hex']
        (self.pty / 'ime/commit').unlink()
        with self.assertRaisesRegex(ValueError, 'missing IME stage'):
            self.verify()


if __name__ == '__main__':
    unittest.main()
