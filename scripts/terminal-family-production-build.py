#!/usr/bin/env python3
"""Build an immutable frontend commit with its exact locked production core."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys

RELEASE = runpy.run_path(str(Path(__file__).with_name('terminal-family-release.py')))
APPS = {
    'anvil': ('anvil', '.', 'anvil'),
    'forge': ('forge', '.', 'forge'),
    'ember': ('ember', '.', 'ember'),
    'frost': ('frost', '.', 'frost'),
    'aether': ('aether', 'src-tauri', 'tauri-terminal-lab'),
    'aether-bridge': ('aether', 'bridge', 'aether-terminal-host'),
    'aether-session': ('aether', 'session', None),
}


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def save(path, value):
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + '\n')


def toolchain_identity(cargo_root, environment):
    return {
        'rustc': subprocess.check_output(
            ['rustc', '-vV'], cwd=cargo_root, env=environment, text=True,
        ).splitlines(),
        'cargo': subprocess.check_output(
            ['cargo', '--version'], cwd=cargo_root, env=environment, text=True,
        ).strip(),
    }


def source_inputs(source):
    return {
        str(path.relative_to(source)): ['symlink', os.readlink(path)] if path.is_symlink() else ['file', sha256(path)]
        for path in sorted(source.rglob('*')) if path.is_file() or path.is_symlink()
    }


def verify_source_inputs(source, expected):
    for name, identity in expected.items():
        path = source / name
        actual = ['symlink', os.readlink(path)] if path.is_symlink() else ['file', sha256(path)]
        if actual != identity:
            raise ValueError(f'the immutable production source changed during the build: {name}')


def extract_production_source(archive, source):
    subprocess.run(['tar', '-xf', '-', '-C', str(source)], input=archive, check=True)
    # Git archives use commit times, which can predate a reused Cargo target
    # even when the source differs. The export is private, so give its inputs
    # current timestamps without changing their content, mode, or link targets.
    for path in source.rglob('*'):
        if not path.is_symlink():
            os.utime(path, follow_symlinks=False)
    os.utime(source)


def production_graph(metadata, revision):
    nodes = {node['id']: node for node in metadata['resolve']['nodes']}
    packages = {}
    for package in metadata['packages']:
        if package['id'] not in nodes or package['name'] not in RELEASE['CORE_PACKAGES']:
            continue
        source = package.get('source', '') or ''
        expected = rf'git\+https://github\.com/beamiter/jterm_core(?:\.git)?\?rev={revision}#{revision}'
        if not re.fullmatch(expected, source) or package['name'] in packages:
            raise ValueError(f"{package['name']}: resolved source differs from the production core pin")
        packages[package['name']] = {
            'source': source, 'version': package['version'],
            'features': sorted(nodes[package['id']]['features']),
        }
    if not packages:
        raise ValueError('the resolved graph contains no shared terminal core')
    return packages


def build(args):
    app, area, binary = APPS[args.project]
    repository = args.root.resolve() / app
    output = args.output.resolve()
    if any(output.is_relative_to(args.root.resolve() / name) for name in RELEASE['REPOSITORIES']):
        raise ValueError('the build directory must be outside the family source repositories')
    for revision in [args.source_revision, args.core_revision]:
        if not RELEASE['SHA'].fullmatch(revision):
            raise ValueError('source and core revisions must be full commit SHAs')
    if RELEASE['git'](repository, 'cat-file', '-t', args.source_revision) != b'commit\n':
        raise ValueError('the source revision is not a local commit')
    output.mkdir(parents=True, exist_ok=False)
    source = output / 'source'
    source.mkdir()
    archive = RELEASE['git'](repository, 'archive', '--format=tar', args.source_revision)
    extract_production_source(archive, source)
    immutable_inputs = source_inputs(source)
    cargo_root = source / area
    manifest, lock = cargo_root / 'Cargo.toml', cargo_root / 'Cargo.lock'
    parse = RELEASE['tomllib'].loads
    pins = RELEASE['app_core_pins'](
        parse(manifest.read_text()), parse(lock.read_text()), {'jterm_engine'}, args.project,
    )
    if set(pins.values()) != {args.core_revision}:
        raise ValueError('the committed frontend pin differs from the requested core revision')
    inputs = {name: sha256(cargo_root / name) for name in ['Cargo.toml', 'Cargo.lock']}
    environment = os.environ.copy()
    environment['CARGO_TARGET_DIR'] = str(args.target_dir.resolve() if args.target_dir else output / 'target')
    environment['GIT_TERMINAL_PROMPT'] = '0'
    record = {
        'schema': 'jterm-family-production-build/v1', 'status': 'failed',
        'project': args.project, 'source_revision': args.source_revision,
        'source_tree': RELEASE['git'](repository, 'rev-parse', args.source_revision + '^{tree}').decode().strip(),
        'core_revision': args.core_revision, 'inputs_sha256': inputs,
        'source_inputs_sha256': hashlib.sha256(json.dumps(immutable_inputs, sort_keys=True).encode()).hexdigest(),
        'source_input_files': len(immutable_inputs),
        **toolchain_identity(cargo_root, environment),
        'build_environment_id': args.build_environment_id,
        'scope': 'immutable frontend source, exact Git dependencies and locked Cargo build',
    }
    host = next(line.removeprefix('host: ') for line in record['rustc'] if line.startswith('host: '))
    target = environment.get('CARGO_BUILD_TARGET', host)
    record['target'] = target
    record['build_environment'] = {
        name: value for name, value in environment.items()
        if name in {'RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'RUSTUP_TOOLCHAIN', 'CC', 'CXX', 'PKG_CONFIG_PATH'}
        or name.startswith('CARGO_PROFILE_RELEASE_')
    }
    try:
        if args.project == 'aether':
            with (output / 'frontend-install.log').open('wb') as log:
                subprocess.run(['npm', 'ci', '--ignore-scripts', '--offline'], cwd=source,
                               env=environment, stdout=log, stderr=subprocess.STDOUT, check=True)
            environment['TAURI_CONFIG'] = subprocess.check_output(
                ['node', str(source / 'scripts/bundle-frontend.mjs'), str(output / 'frontend')],
                cwd=source, env=environment, text=True,
            ).strip()
            record['frontend'] = {
                'package_lock_sha256': sha256(source / 'package-lock.json'),
                'node': subprocess.check_output(
                    ['node', '--version'], cwd=source, env=environment, text=True,
                ).strip(),
                'tauri_config': json.loads(environment['TAURI_CONFIG']),
                'files': {str(path.relative_to(output)): sha256(path)
                          for path in sorted((output / 'frontend').rglob('*')) if path.is_file()},
            }
        cargo_flags = ['--locked', '--offline']
        if args.features:
            cargo_flags += ['--features', args.features]
        metadata = subprocess.check_output(
            ['cargo', 'metadata', '--format-version=1', '--filter-platform', target, *cargo_flags],
            cwd=cargo_root, env=environment,
        )
        (output / 'metadata.json').write_bytes(metadata)
        graph = json.loads(metadata)
        record['core_packages'] = production_graph(graph, args.core_revision)
        root = graph['resolve']['root']
        record['resolved_features'] = next(node['features'] for node in graph['resolve']['nodes'] if node['id'] == root)
        command = ['cargo', 'build', '--release', '--message-format=json-render-diagnostics', *cargo_flags]
        if binary:
            command += ['--bin', binary]
        record['command'] = command
        binaries = {}
        cached = set()
        with (output / 'build.jsonl').open('w') as messages, (output / 'build.log').open('w') as log:
            with subprocess.Popen(command, cwd=cargo_root, env=environment, stdout=subprocess.PIPE,
                                  stderr=log, text=True) as process:
                for line in process.stdout:
                    messages.write(line)
                    message = json.loads(line)
                    if message.get('reason') == 'compiler-message':
                        log.write(message.get('message', {}).get('rendered', ''))
                    if message.get('reason') == 'compiler-artifact' and message.get('package_id') == root:
                        executable = message.get('executable')
                        if executable:
                            name = message['target']['name']
                            if message.get('fresh') is not False:
                                cached.add(name)
                                continue
                            path = Path(executable)
                            retained = output / 'binaries' / path.name
                            retained.parent.mkdir(exist_ok=True)
                            shutil.copy2(path, retained)
                            binaries[name] = {
                                'path': str(retained), 'build_path': str(path), 'sha256': sha256(retained),
                            }
                record['exit_code'] = process.wait()
        if record['exit_code']:
            raise ValueError('production Cargo build failed; inspect build.log')
        if cached:
            raise ValueError('Cargo reused a cached production executable: ' + ', '.join(sorted(cached)))
        if binary and binary not in binaries:
            raise ValueError('Cargo did not report the requested production binary')
        if any(sha256(cargo_root / name) != digest for name, digest in inputs.items()):
            raise ValueError('the production manifest or lock changed during the build')
        verify_source_inputs(source, immutable_inputs)
        record['binaries'] = binaries
        record['status'] = 'passed'
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        record['error'] = str(error)
        raise
    finally:
        save(output / 'receipt.json', record)
    return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('project', choices=APPS)
    parser.add_argument('--root', type=Path, default=RELEASE['FAMILY_ROOT'])
    parser.add_argument('--source-revision', required=True)
    parser.add_argument('--core-revision', required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--build-environment-id', help='immutable SDK/container identity for the build receipt')
    parser.add_argument('--target-dir', type=Path, help='optional reusable Cargo cache; binaries are retained separately')
    parser.add_argument('--features', help='explicit production feature set, recorded in the receipt')
    args = parser.parse_args()
    print(json.dumps(build(args), indent=2, sort_keys=True))


if __name__ == '__main__':
    try:
        main()
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
