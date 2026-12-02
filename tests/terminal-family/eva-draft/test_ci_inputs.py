import base64
import copy
import json
import unittest

import ci_inputs


class HostedCohortTests(unittest.TestCase):
    def setUp(self):
        self.default = ci_inputs.HERE / 'inputs.json'
        self.release = copy.deepcopy(ci_inputs.GATE['load_inputs'](self.default))
        self.core = self.release['repositories']['jterm_core']['commit']
        for app in ci_inputs.GATE['APPS']:
            self.release['repositories'][app]['locked_core_sources'] = [
                f'git+https://github.com/beamiter/jterm_core.git?rev={self.core}#{self.core}'
            ]

    def encoded_release(self):
        return (json.dumps(self.release, indent=2) + '\n').encode()

    def test_default_restores_the_checked_in_bytes(self):
        raw, selected = ci_inputs.select(self.default, '', '')
        self.assertEqual(raw, self.default.read_bytes())
        result = ci_inputs.outputs(raw, selected)
        self.assertEqual(ci_inputs.restore(result['payload'], result['digest']), raw)

    def test_release_dispatch_round_trip_binds_all_checkouts(self):
        raw = self.encoded_release()
        fields = ci_inputs.dispatch(raw)
        selected, data = ci_inputs.select(self.default, fields['release_inputs'], fields['release_inputs_sha256'])
        result = ci_inputs.outputs(selected, data)
        self.assertEqual(ci_inputs.restore(result['payload'], result['digest']), raw)
        matrix = json.loads(result['matrix'])['include']
        self.assertEqual({row['app']: row['commit'] for row in matrix},
                         {app: data['repositories'][app]['commit'] for app in ci_inputs.GATE['APPS']})
        self.assertEqual(result['core'], self.core)
        self.assertEqual(result['coordinator'], data['repositories']['jcompanion']['commit'])
        self.assertEqual(result['shell'], data['auxiliary']['jsh']['commit'])
        self.assertEqual(result['wm'], data['auxiliary']['jwm']['commit'])

    def test_either_missing_dispatch_field_and_wrong_digest_fail(self):
        text = self.encoded_release().decode()
        for release, digest in ((text, ''), ('', '0' * 64)):
            with self.subTest(release=bool(release)), self.assertRaisesRegex(ValueError, 'supplied together'):
                ci_inputs.select(self.default, release, digest)
        with self.assertRaisesRegex(ValueError, 'requested SHA-256'):
            ci_inputs.select(self.default, text, '0' * 64)

    def test_release_rejects_old_or_foreign_core_pin(self):
        sources = self.release['repositories']['forge']['locked_core_sources']
        sources[0] = f'git+https://github.com/other/jterm_core.git#{self.core}'
        with self.assertRaisesRegex(ValueError, 'forge does not lock the release core'):
            ci_inputs.dispatch(self.encoded_release())
        sources[0] = f'git+https://github.com/beamiter/jterm_core.git?rev={"1" * 40}#{self.core}'
        with self.assertRaisesRegex(ValueError, 'forge does not lock the release core'):
            ci_inputs.dispatch(self.encoded_release())
        sources[0] = f'git+https://github.com/beamiter/jterm_core.git#{"1" * 40}'
        with self.assertRaisesRegex(ValueError, 'forge does not lock the release core'):
            ci_inputs.dispatch(self.encoded_release())

    def test_restore_rejects_encoding_digest_and_identity_errors(self):
        raw = self.encoded_release()
        payload = base64.b64encode(raw).decode()
        with self.assertRaisesRegex(ValueError, 'invalid frozen inputs encoding'):
            ci_inputs.restore(payload + '\n', ci_inputs.digest(raw))
        with self.assertRaisesRegex(ValueError, 'digest changed'):
            ci_inputs.restore(payload, '0' * 64)
        self.release['auxiliary'].pop('jwm')
        incomplete = self.encoded_release()
        with self.assertRaisesRegex(ValueError, 'pinned jsh and JWM'):
            ci_inputs.restore(base64.b64encode(incomplete).decode(), ci_inputs.digest(incomplete))

    def test_duplicate_keys_and_oversize_are_rejected(self):
        raw = self.encoded_release().replace(b'"schema":', b'"schema":null,"schema":', 1)
        with self.assertRaisesRegex(ValueError, 'duplicate JSON key'):
            ci_inputs.dispatch(raw)
        with self.assertRaisesRegex(ValueError, 'invalid frozen inputs size'):
            ci_inputs.dispatch(b' ' * (ci_inputs.MAX_INPUT_BYTES + 1))


if __name__ == '__main__':
    unittest.main()
