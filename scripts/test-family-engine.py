#!/usr/bin/env python3
"""Test candidate checkout routing only; Cargo is deliberately mocked."""
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
RUNNER = Path(__file__).with_name('family-cargo.py').resolve()
spec = importlib.util.spec_from_file_location('family_cargo', RUNNER)
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)


class EngineRoutingTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='family-routing-')
        self.addCleanup(self.temp.cleanup)
        self.family = Path(self.temp.name)
        self.script = self.family / 'jterm_core/scripts/family-cargo.py'
        self.script.parent.mkdir(parents=True)
        for project in runner.PROJECTS:
            self.crate(self.family / project, project)
        for crate in ('src-tauri', 'bridge', 'session'):
            self.crate(self.family / 'aether' / crate, crate)
        (self.family / 'aether/web').mkdir()
        self.nested = self.family / 'jterm_core/crates/jterm_engine'
        self.crate(self.nested, 'jterm_engine')
        self.crate(self.nested.with_name('jterm_media'), 'jterm_media')
        self.crate(self.nested.with_name('jterm_runtime'), 'jterm_runtime')
        self.crate(self.nested.with_name('jterm_protocol'), 'jterm_protocol')
        self.crate(self.nested.with_name('jterm_gtk_view'), 'jterm_gtk_view')
        self.crate(self.nested.with_name('jterm_remote_client'), 'jterm_remote_client')

    def crate(self, path, name):
        path.mkdir(parents=True, exist_ok=True)
        (path / 'Cargo.toml').write_text(f'[package]\nname = "{name}"\nversion = "0.0.0"\n')
        (path / 'Cargo.lock').write_text('# private lock fixture\n')
        (path / 'src').mkdir(exist_ok=True)
        (path / 'src/lib.rs').write_text('// source fixture\n')

    def test_gtk_shared_terminal_is_private_and_opted_in(self):
        for app in ('forge', 'anvil'):
            with self.subTest(app=app):
                source = self.family / app / 'Cargo.toml'
                baseline = source.read_text() + '\n[dependencies]\n'
                source.write_text(baseline)

                def run(command, cwd, env):
                    self.assertEqual(env[f"JTERM_{app.upper()}_SHARED_TERMINAL"], "1")
                    self.assertIn('jterm_gtk_view = { path = "../jterm_core/crates/jterm_gtk_view" }',
                                  (Path(cwd) / 'Cargo.toml').read_text())
                    self.assertEqual((Path(cwd) / '../jterm_core/crates/jterm_gtk_view/src').resolve(),
                                     self.nested.with_name('jterm_gtk_view') / 'src')
                    core_crates = Path(cwd).parent / 'jterm_core' / 'crates'
                    self.assertEqual((core_crates / 'jterm_engine/src').resolve(), self.nested / 'src')
                    self.assertFalse((core_crates / 'jterm_engine/Cargo.toml').is_symlink())
                    self.assertFalse((Path(cwd).parent / 'jterm_engine').exists())
                    self.assertFalse((Path(cwd).parent / 'jterm_gtk_view').exists())
                    return type('Result', (), {'returncode': 0})()

                with patch.object(runner, '__file__', str(self.script)), \
                     patch.object(sys, 'argv', [str(RUNNER), f'--{app}-shared-terminal', app, 'check']), \
                     patch.object(runner.subprocess, 'run', side_effect=run):
                    self.assertEqual(runner.main(), 0)
                self.assertEqual(source.read_text(), baseline)

    def test_published_gtk_view_defaults_to_the_local_core_candidate(self):
        for app in ('forge', 'anvil'):
            with self.subTest(app=app):
                manifest = self.family / app / 'Cargo.toml'
                baseline = manifest.read_text() + (
                    '\n[dependencies]\n'
                    'jterm_gtk_view = { git = "https://github.com/beamiter/jterm_core.git" }\n'
                )
                manifest.write_text(baseline)

                def run(command, cwd, env):
                    core = Path(cwd).parent / 'jterm_core'
                    prefix = 'patch."https://github.com/beamiter/jterm_core.git".'
                    self.assertIn(prefix + 'jterm_core.path=' + json.dumps(str(core)), command)
                    view = core / 'crates/jterm_gtk_view'
                    self.assertIn(prefix + 'jterm_gtk_view.path=' + json.dumps(str(view)), command)
                    self.assertEqual((view / 'src').resolve(), self.nested.with_name('jterm_gtk_view') / 'src')
                    self.assertNotIn('--features', command)
                    self.assertNotIn(f'JTERM_{app.upper()}_SHARED_TERMINAL', env)
                    self.assertEqual((Path(cwd) / 'Cargo.toml').read_text(), baseline)
                    return type('Result', (), {'returncode': 0})()

                with patch.object(runner, '__file__', str(self.script)), \
                     patch.object(sys, 'argv', [str(RUNNER), app, 'check']), \
                     patch.object(runner.subprocess, 'run', side_effect=run):
                    self.assertEqual(runner.main(), 0)

    def test_frontend_git_crates_share_the_candidate_core_types(self):
        for app, shared_crate in (('ember', 'jterm_protocol'), ('forge', 'jterm_runtime'),
                                  ('frost', 'jterm_media')):
            with self.subTest(app=app):
                lock = self.family / app / 'Cargo.lock'
                lock.write_text('[[package]]\n'
                                f'name = "{shared_crate}"\nversion = "0.1.0"\n'
                                'source = "git+https://github.com/beamiter/jterm_core?rev=123#123"\n')

                def run(command, cwd, env):
                    candidate = Path(cwd).parent / 'jterm_core/crates' / shared_crate
                    patch_key = f'patch."{runner.CORE_GIT}".{shared_crate}.path='
                    self.assertEqual(command.count(patch_key + json.dumps(str(candidate))), 1)
                    self.assertEqual((candidate / 'src').resolve(), self.nested.parent / shared_crate / 'src')
                    self.assertFalse((candidate / 'Cargo.toml').is_symlink())
                    self.assertFalse((candidate / 'Cargo.lock').is_symlink())
                    return type('Result', (), {'returncode': 0})()

                with patch.object(runner, '__file__', str(self.script)), \
                     patch.object(sys, 'argv', [str(RUNNER), app, 'test']), \
                     patch.object(runner.subprocess, 'check_output', return_value='host: x86_64-unknown-linux-gnu\n'), \
                     patch.object(runner.subprocess, 'run', side_effect=run):
                    self.assertEqual(runner.main(), 0)

    def test_candidate_receipt_patches_only_the_gtk_parent_of_the_pcre_subject(self):
        manifest = self.family / 'forge/Cargo.toml'
        manifest.write_text(manifest.read_text() + '\n[dependencies]\n'
                            'jterm_gtk_view = { git = "https://github.com/beamiter/jterm_core.git" }\n')
        lock = manifest.with_name('Cargo.lock')
        package = ('[[package]]\nname = "{}"\nversion = "0.1.0"\n'
                   'source = "git+https://github.com/beamiter/jterm_core?rev=123#123"\n')
        parent = package.format('jterm_gtk_view')
        media = package.format('jterm_media')
        helper = package.format('jterm_pcre_subject')
        receipt = self.family / 'forge.json'

        def build(cargo_root, paths, patches, args, environment, output):
            expected = f'patch."{runner.CORE_GIT}".'
            self.assertEqual(patches, [
                '--config', expected + 'jterm_gtk_view.path=' + json.dumps(str(paths['jterm_gtk_view'])),
                '--config', expected + 'jterm_media.path=' + json.dumps(str(paths['jterm_media'])),
            ])
            self.assertEqual(paths['jterm_media'], paths['jterm_core'] / 'crates/jterm_media')
            self.assertEqual(output, receipt)
            return 0

        with patch.object(runner, '__file__', str(self.script)), \
             patch.object(sys, 'argv', [str(RUNNER), '--candidate-receipt', str(receipt), 'forge', 'check']), \
             patch.object(runner, 'candidate_build', side_effect=build) as candidate_build:
            lock.write_text(parent + helper + media)
            self.assertEqual(runner.main(), 0)
            lock.write_text(helper)
            with self.assertRaisesRegex(ValueError, 'unrecognized terminal core packages.*jterm_pcre_subject'):
                runner.main()
            candidate_build.assert_called_once()

    def test_effective_graph_requires_the_nested_pcre_subject_and_gtk_parent(self):
        core = self.family / 'jterm_core'
        gtk = core / 'crates/jterm_gtk_view'
        paths = {'jterm_core': core, 'jterm_gtk_view': gtk, 'jterm_media': core / 'crates/jterm_media'}
        helper_manifest = gtk / 'pcre_subject/Cargo.toml'
        parent = {'name': 'jterm_gtk_view', 'id': 'view', 'source': None, 'version': '0.1.0',
                  'manifest_path': str(gtk / 'Cargo.toml')}
        helper = {'name': 'jterm_pcre_subject', 'id': 'subject', 'source': None, 'version': '0.1.0',
                  'manifest_path': str(helper_manifest)}
        media = {'name': 'jterm_media', 'id': 'media', 'source': None, 'version': '0.1.0',
                 'manifest_path': str(paths['jterm_media'] / 'Cargo.toml')}

        def graph(*packages):
            return {'packages': packages,
                    'resolve': {'nodes': [{'id': package['id'], 'features': []} for package in packages]}}

        entries = runner.effective_core_graph(graph(parent, helper, media), paths)
        self.assertEqual(entries['jterm_pcre_subject']['manifest'], str(helper_manifest.relative_to(core)))
        self.assertEqual(entries['jterm_media']['manifest'], 'crates/jterm_media/Cargo.toml')
        for name, row in entries.items():
            self.assertEqual(row['manifest'], runner.CORE_MANIFESTS[name])
        with self.assertRaisesRegex(ValueError, 'no candidate GTK parent'):
            runner.effective_core_graph(graph(helper), paths)
        with self.assertRaisesRegex(ValueError, 'escapes the candidate core'):
            runner.effective_core_graph(
                graph(parent, dict(helper, manifest_path=str(gtk / 'diverted/Cargo.toml'))), paths)
        with self.assertRaisesRegex(ValueError, 'escapes the candidate core'):
            runner.effective_core_graph(
                graph(parent, dict(media, manifest_path=str(core / 'outside/Cargo.toml'))), paths)

    def test_aether_local_core_crates_resolve_inside_private_siblings(self):
        source = self.family / 'aether'
        for crate in ('session', 'bridge'):
            manifest = source / crate / 'Cargo.toml'
            manifest.write_text(manifest.read_text() + '\n[dependencies]\n'
                                f'jterm_engine = {{ path = "{runner.AETHER_LOCAL_ENGINE}" }}\n')
        bridge = source / 'bridge' / 'Cargo.toml'
        bridge.write_text(bridge.read_text()
                          + 'jterm_protocol = { path = "../../jterm_core/crates/jterm_protocol" }\n')
        desktop = source / 'src-tauri' / 'Cargo.toml'
        desktop.write_text(desktop.read_text() + '\n[dependencies]\n'
                           'jterm_remote_client = { path = "../../jterm_core/crates/jterm_remote_client" }\n')

        def run(command, cwd, env):
            core_crates = Path(cwd) / '../../jterm_core/crates'
            for crate in ('jterm_engine', 'jterm_runtime', 'jterm_protocol', 'jterm_remote_client'):
                path = core_crates / crate
                self.assertFalse((path / 'Cargo.toml').is_symlink())
                self.assertEqual((path / 'src').resolve(), self.nested.parent / crate / 'src')
            self.assertNotIn('--config', command)
            return type('Result', (), {'returncode': 0})()

        with patch.object(runner, '__file__', str(self.script)), \
             patch.object(sys, 'argv', [str(RUNNER), 'aether', 'check']), \
             patch.object(runner.subprocess, 'run', side_effect=run):
            self.assertEqual(runner.main(), 0)

    def test_aether_git_runtime_uses_the_same_private_engine(self):
        manifest = self.family / 'aether/session/Cargo.toml'
        manifest.write_text(
            manifest.read_text() + "\n[target.'cfg(target_os = \"linux\")'.dependencies]\n"
            'jterm_runtime = { git = "https://github.com/beamiter/jterm_core" }\n'
        )

        def run(command, cwd, env):
            root = Path(cwd).parent.parent
            for crate in ('jterm_engine', 'jterm_runtime'):
                override = f'patch."https://github.com/beamiter/jterm_core.git".{crate}.path='
                self.assertIn(override + json.dumps(str(root / crate)), command)
                self.assertEqual((root / crate / 'src').resolve(), self.nested.parent / crate / 'src')
            return type('Result', (), {'returncode': 0})()

        with patch.object(runner, '__file__', str(self.script)), \
             patch.object(sys, 'argv', [str(RUNNER), 'aether-session', 'check']), \
             patch.object(runner.subprocess, 'run', side_effect=run):
            self.assertEqual(runner.main(), 0)

    def test_aether_candidate_uses_the_selected_worktree(self):
        worktree = self.family / 'aether-candidate'
        for crate in ('src-tauri', 'bridge', 'session'):
            self.crate(worktree / crate, crate)

        def run(command, cwd, env):
            self.assertEqual((Path(cwd) / 'src').resolve(), worktree / 'src-tauri/src')
            self.assertFalse((Path(cwd) / 'Cargo.lock').is_symlink())
            return type('Result', (), {'returncode': 0})()

        with patch.object(runner, '__file__', str(self.script)), \
             patch.object(sys, 'argv', [str(RUNNER), '--aether-checkout', str(worktree), 'aether', 'check']), \
             patch.object(runner.subprocess, 'run', side_effect=run):
            self.assertEqual(runner.main(), 0)

    def test_aether_desktop_workspace_dependency_mirrors_one_core_tree(self):
        source = self.family / 'aether'
        for name in ('session', 'bridge'):
            manifest = source / name / 'Cargo.toml'
            manifest.write_text(
                manifest.read_text() + '\n[dependencies]\n'
                f'jterm_engine = {{ path = "{runner.AETHER_LOCAL_ENGINE}" }}\n'
            )
        bridge = source / 'bridge' / 'Cargo.toml'
        bridge.write_text(bridge.read_text()
                          + 'jterm_protocol = { path = "../../jterm_core/crates/jterm_protocol" }\n')
        desktop = source / 'src-tauri' / 'Cargo.toml'
        desktop.write_text(desktop.read_text() + '\n[dependencies]\n'
                           'jterm_core = { path = "../../jterm_core" }\n')

        def run(command, cwd, env):
            root = Path(cwd).parent.parent
            core = root / 'jterm_core'
            self.assertEqual((core / 'src').resolve(), self.family / 'jterm_core/src')
            for crate in ('jterm_engine', 'jterm_runtime', 'jterm_protocol'):
                path = core / 'crates' / crate
                self.assertFalse((path / 'Cargo.toml').is_symlink())
                self.assertEqual((path / 'src').resolve(), self.nested.parent / crate / 'src')
                self.assertFalse((root / crate).exists())
            self.assertIn('patch."https://github.com/beamiter/jterm_core.git".jterm_core.path='
                          + json.dumps(str(core)), command)
            return type('Result', (), {'returncode': 0})()

        with patch.object(runner, '__file__', str(self.script)), \
             patch.object(sys, 'argv', [str(RUNNER), 'aether', 'check']), \
             patch.object(runner.subprocess, 'run', side_effect=run):
            self.assertEqual(runner.main(), 0)

    def test_candidate_mirrors_and_standalone_boundary(self):
        for nested in (True, False):
            if not nested:
                (self.nested / 'Cargo.toml').unlink()
            engine = self.nested if nested else self.family / 'jterm_engine'
            for project in ('jterm_engine', 'ember', 'frost', 'forge'):
                for subcommand in ('check', 'clippy', 'test'):
                    with self.subTest(nested=nested, project=project, subcommand=subcommand):
                        def run(command, cwd, env):
                            root = Path(cwd).parent
                            source = engine if project == 'jterm_engine' else self.family / project
                            self.assertEqual((Path(cwd) / 'src').resolve(), source / 'src')
                            self.assertFalse((Path(cwd) / 'Cargo.toml').is_symlink())
                            self.assertFalse((Path(cwd) / 'Cargo.lock').is_symlink())
                            if project in ('ember', 'frost'):
                                engine_path = root / 'jterm_core/crates/jterm_engine' if nested else root / 'jterm_engine'
                                self.assertEqual((engine_path / 'src').resolve(), engine / 'src')
                                self.assertIn('patch."https://github.com/beamiter/jterm_core.git".jterm_engine.path='
                                              + json.dumps(str(engine_path)), command)
                            if project == 'jterm_engine':
                                self.assertFalse((root / 'jagent').exists())
                                self.assertFalse((root / 'jterm_core').exists())
                                self.assertNotIn('--config', command)
                            else:
                                self.assertGreater(command.index('--config'), 1)
                            self.assertIn('--offline', command)
                            self.assertEqual(command[:2], ['cargo', subcommand])
                            if subcommand == 'test':
                                self.assertIn(str(source), env['CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER'])
                            # A Cargo rewrite must not alter the real lockfile.
                            (Path(cwd) / 'Cargo.lock').write_text('rewritten in mirror\n')
                            return type('Result', (), {'returncode': 0})()
                        with patch.object(runner, '__file__', str(self.script)), \
                             patch.object(sys, 'argv', [str(RUNNER), project, subcommand]), \
                             patch.object(runner.subprocess, 'check_output', return_value='host: x86_64-unknown-linux-gnu\n'), \
                             patch.object(runner.subprocess, 'run', side_effect=run):
                            self.assertEqual(runner.main(), 0)
                        source = engine if project == 'jterm_engine' else self.family / project
                        self.assertEqual((source / 'Cargo.lock').read_text(), '# private lock fixture\n')


    def test_aether_nested_crates_keep_all_locks_private(self):
        for selected in (*runner.AETHER_CRATES, 'all'):
            with self.subTest(selected=selected):
                calls = []
                def run(command, cwd, env):
                    cwd = Path(cwd)
                    calls.append(cwd.name)
                    if cwd.name not in runner.AETHER_CRATES.values():
                        return type('Result', (), {'returncode': 0})()
                    root = cwd.parent.parent
                    source = self.family / 'aether'
                    for crate in ('src-tauri', 'bridge', 'session'):
                        mirrored = root / 'aether' / crate
                        self.assertFalse((mirrored / 'Cargo.toml').is_symlink())
                        self.assertFalse((mirrored / 'Cargo.lock').is_symlink())
                        self.assertEqual((mirrored / 'src').resolve(), source / crate / 'src')
                        (mirrored / 'Cargo.lock').write_text('cargo rewrote nested lock')
                    self.assertEqual((cwd / '../bridge').resolve(), root / 'aether/bridge')
                    self.assertEqual((cwd / '../session').resolve(), root / 'aether/session')
                    self.assertEqual((cwd / '../web').resolve(), source / 'web')
                    engine = root / 'jterm_core/crates/jterm_engine' if selected == 'all' else root / 'jterm_engine'
                    self.assertIn('patch."https://github.com/beamiter/jterm_core.git".jterm_engine.path='
                                  + json.dumps(str(engine)), command)
                    self.assertIn('--offline', command)
                    self.assertIn(str(source / cwd.name),
                                  env['CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER'])
                    if selected in runner.AETHER_CRATES:
                        self.assertFalse((root / 'jagent').exists())
                        self.assertFalse((root / 'jterm_core').exists())
                    return type('Result', (), {'returncode': 0})()
                with patch.object(runner, '__file__', str(self.script)), \
                     patch.object(sys, 'argv', [str(RUNNER), selected, 'test']), \
                     patch.object(runner.subprocess, 'check_output', return_value='host: x86_64-unknown-linux-gnu\n'), \
                     patch.object(runner.subprocess, 'run', side_effect=run):
                    self.assertEqual(runner.main(), 0)
                aether_calls = [name for name in calls if name in runner.AETHER_CRATES.values()]
                self.assertEqual(aether_calls, list(runner.AETHER_CRATES.values()) if selected == 'all'
                                 else [runner.AETHER_CRATES[selected]])
                for crate in ('src-tauri', 'bridge', 'session'):
                    self.assertEqual((self.family / 'aether' / crate / 'Cargo.lock').read_text(),
                                     '# private lock fixture\n')


if __name__ == '__main__':
    unittest.main()
