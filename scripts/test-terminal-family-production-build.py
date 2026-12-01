#!/usr/bin/env python3
"""Regression checks for the exact production source graph gate."""
from pathlib import Path
import runpy
import tempfile
import unittest

PRODUCTION = runpy.run_path(str(Path(__file__).with_name('terminal-family-production-build.py')))
REVISION = 'a' * 40


def metadata(*sources):
    packages = [
        {'id': str(index), 'name': 'jterm_engine', 'version': '0.1.0', 'source': source}
        for index, source in enumerate(sources)
    ]
    return {'packages': packages, 'resolve': {'nodes': [
        {'id': package['id'], 'features': ['test-feature']} for package in packages
    ]}}


class ProductionGraphTests(unittest.TestCase):
    def test_exact_git_identity_preserves_effective_features(self):
        for suffix in ['', '.git']:
            source = f'git+https://github.com/beamiter/jterm_core{suffix}?rev={REVISION}#{REVISION}'
            graph = PRODUCTION['production_graph'](metadata(source), REVISION)
            self.assertEqual(graph['jterm_engine']['features'], ['test-feature'])
            self.assertEqual(graph['jterm_engine']['source'], source)

    def test_path_override_or_another_revision_cannot_pass(self):
        valid = f'git+https://github.com/beamiter/jterm_core?rev={REVISION}#{REVISION}'
        for source in [None, '', valid.replace(REVISION, 'b' * 40), valid.replace('beamiter', 'another')]:
            with self.subTest(source=source), self.assertRaises(ValueError):
                PRODUCTION['production_graph'](metadata(source), REVISION)

    def test_generated_outputs_preserve_source_identity_but_modified_inputs_fail(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory)
            (source / 'Cargo.lock').write_text('original lock')
            (source / 'code.rs').write_text('original code')
            expected = PRODUCTION['source_inputs'](source)
            (source / 'generated-output').write_text('generated')
            PRODUCTION['verify_source_inputs'](source, expected)
            (source / 'code.rs').write_text('changed code')
            with self.assertRaisesRegex(ValueError, 'code.rs'):
                PRODUCTION['verify_source_inputs'](source, expected)

    def test_duplicate_core_and_an_empty_graph_cannot_pass(self):
        source = f'git+https://github.com/beamiter/jterm_core?rev={REVISION}#{REVISION}'
        for graph in [metadata(source, source), metadata()]:
            with self.assertRaises(ValueError):
                PRODUCTION['production_graph'](graph, REVISION)


if __name__ == '__main__':
    unittest.main()
