#!/usr/bin/env python3
"""Fail-closed lock graph extraction and private-lock preservation checks."""
import copy
from pathlib import Path
import tempfile
import tomllib
import unittest

from dependency_closure import (
    CANDIDATE_LOCK,
    ClosureError,
    apply_engine_closure,
    engine_closure,
    standalone_engine_closure,
    verify_standalone_engine_lock,
)
from run import engine_build_identity


REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
REVISION = "1" * 40


def fixture(engine_dependencies=None, a_dependencies=None, extra=""):
    direct = engine_dependencies if engine_dependencies is not None else ['a']
    indirect = a_dependencies if a_dependencies is not None else ['b 1.0.0']
    import json
    return f'''version = 4

[[package]]
name = "jterm_engine"
version = "0.1.0"
source = "git+https://github.com/beamiter/jterm_core.git?rev={REVISION}#{REVISION}"
dependencies = {json.dumps(direct)}

[[package]]
name = "a"
version = "1.0.0"
source = "{REGISTRY}"
checksum = "{'a' * 64}"
dependencies = {json.dumps(indirect)}

[[package]]
name = "b"
version = "1.0.0"
source = "{REGISTRY}"
checksum = "{'b' * 64}"

[[package]]
name = "b"
version = "2.0.0"
source = "{REGISTRY}"
checksum = "{'c' * 64}"
{extra}'''


class ClosureTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.lock = self.root / "frontend.lock"
        self.private = self.root / "private"
        self.private.mkdir()
        (self.private / "Cargo.toml").write_text('[package]\nname="jterm_engine"\nversion="0.1.0"\n')

    def tearDown(self):
        self.temporary.cleanup()

    def capture(self, source):
        self.lock.write_text(source)
        return engine_closure(self.lock)

    def test_candidate_identity_and_lock_are_separate_even_when_packages_match(self):
        production = self.capture(fixture())
        apply_engine_closure(self.private, production)
        private_lock = self.private / "Cargo.lock"
        committed_bytes = private_lock.read_bytes()
        candidate = standalone_engine_closure(committed_bytes, REVISION)
        self.assertEqual(candidate["sha256"], production["sha256"])
        self.assertNotEqual(
            engine_build_identity(REVISION, candidate), engine_build_identity(REVISION, production)
        )
        receipt = verify_standalone_engine_lock(self.private, candidate)
        self.assertEqual(receipt["lock_source"], CANDIDATE_LOCK)
        self.assertEqual(private_lock.read_bytes(), committed_bytes)
        private_lock.write_bytes(committed_bytes + b"\n")
        with self.assertRaises(ClosureError):
            verify_standalone_engine_lock(self.private, candidate)

    def test_reachable_versions_and_qualifiers_survive_private_lock(self):
        raw = fixture()
        closure = self.capture(raw)
        self.assertEqual([(p['name'], p['version']) for p in closure['packages']],
                         [('a', '1.0.0'), ('b', '1.0.0'), ('jterm_engine', '0.1.0')])
        receipt = apply_engine_closure(self.private, closure)
        self.assertEqual(self.lock.read_text(), raw)
        self.assertTrue(receipt['frontend_lock_unchanged'])
        generated = tomllib.loads((self.private / 'Cargo.lock').read_text())
        self.assertEqual(generated['package'], closure['packages'])
        root = next(p for p in generated['package'] if p['name'] == 'jterm_engine')
        self.assertNotIn('source', root)
        a = next(p for p in generated['package'] if p['name'] == 'a')
        self.assertEqual(a['dependencies'], ['b 1.0.0'])
        self.assertIn('checksum = "' + 'b' * 64 + '"', (self.private / 'Cargo.lock').read_text())

    def test_conflicting_unqualified_versions_block(self):
        with self.assertRaisesRegex(ClosureError, 'resolved to 2 packages'):
            self.capture(fixture(a_dependencies=['b']))

    def test_unresolved_dependency_blocks(self):
        with self.assertRaisesRegex(ClosureError, 'resolved to 0 packages'):
            self.capture(fixture(a_dependencies=['b 9.0.0']))

    def test_full_source_qualifier_is_preserved(self):
        reference = f'b 1.0.0 ({REGISTRY})'
        closure = self.capture(fixture(a_dependencies=[reference]))
        apply_engine_closure(self.private, closure)
        a = next(p for p in closure['packages'] if p['name'] == 'a')
        self.assertEqual(a['dependencies'], [reference])

    def test_missing_checksum_blocks(self):
        with self.assertRaisesRegex(ClosureError, 'checksum'):
            self.capture(fixture().replace('checksum = "' + 'b' * 64 + '"\n', ''))

    def test_transitive_git_dependency_blocks(self):
        source = fixture().replace(f'source = "{REGISTRY}"',
                                   'source = "git+https://example.invalid/unreviewed#' + 'f' * 40 + '"', 1)
        with self.assertRaisesRegex(ClosureError, 'non-registry'):
            self.capture(source)

    def test_duplicate_engine_roots_block(self):
        other = '\n[[package]]\nname="jterm_engine"\nversion="0.2.0"\n'
        with self.assertRaisesRegex(ClosureError, 'exactly one'):
            self.capture(fixture(extra=other))

    def test_source_lock_change_and_tampered_graph_block(self):
        closure = self.capture(fixture())
        modified = copy.deepcopy(closure)
        modified['packages'][0]['version'] = '8.0.0'
        with self.assertRaisesRegex(ClosureError, 'graph hash mismatch'):
            apply_engine_closure(self.private, modified)
        self.lock.write_text(self.lock.read_text() + '\n')
        with self.assertRaisesRegex(ClosureError, 'changed after'):
            apply_engine_closure(self.private, closure)

    def test_missing_direct_dependency_blocks_even_if_transitive_and_preserves_files(self):
        original = fixture()
        closure = self.capture(original)
        engine_lock = self.private / "Cargo.lock"
        engine_lock.write_bytes(b"retained lock")
        manifest = (self.private / "Cargo.toml")
        manifest.write_text(manifest.read_text() + '[dependencies]\nb = "1"\n')
        with self.assertRaisesRegex(ClosureError, "missing required direct engine dependencies: b;"):
            apply_engine_closure(self.private, closure)
        self.assertEqual(self.lock.read_text(), original)
        self.assertEqual(engine_lock.read_bytes(), b"retained lock")

    def test_direct_alias_is_resolved_and_optional_edge_is_not_required(self):
        closure = self.capture(fixture())
        manifest = self.private / "Cargo.toml"
        manifest.write_text(manifest.read_text() + '[dependencies]\na_alias = {package = "a", version = "1"}\n'
                            + 'optional = {version = "1", optional = true}\n')
        receipt = apply_engine_closure(self.private, closure)
        self.assertTrue(receipt["frontend_lock_unchanged"])

    def test_refuses_original_lock_as_destination(self):
        destination = self.private / 'Cargo.lock'
        destination.write_text(fixture())
        closure = engine_closure(destination)
        with self.assertRaisesRegex(ClosureError, 'original frontend lock'):
            apply_engine_closure(self.private, closure)


if __name__ == '__main__':
    unittest.main()
