#!/usr/bin/env python3
"""Rotate isolated Xvfb trials of the five desktops and external X11 peers.

Example: python3 family-pixels.py --output /tmp/fresh --rounds 4 \
    anvil.old=/path/anvil anvil.new=/other/anvil kitty=/usr/bin/kitty
Only the key-to-root-pixel probe is timed. This cannot measure physical scanout.
"""
import argparse
import json
import os
from pathlib import Path
import re
import runpy
import signal
import statistics
import subprocess
import sys
import time
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
NATIVE = runpy.run_path(str(HERE / 'gtk-native-experiments.py'))
PIXEL = HERE / 'terminal-key-to-pixel.py'
WINIT = runpy.run_path(str(HERE / 'native-resource-launch.py'))
APPS = {'anvil', 'forge', 'ember', 'frost', 'aether', 'kitty', 'alacritty',
        'xterm', 'ghostty', 'wezterm'}
FONT = 'DejaVu Sans Mono'


def target(value):
    label, sep, path = value.partition('=')
    if not sep or not re.fullmatch(r'[a-z]+(?:\.[\w-]+)?', label) or label.split('.')[0] not in APPS:
        raise argparse.ArgumentTypeError('expected supported app[.label]=binary')
    binary = Path(path).resolve()
    if not binary.is_file() or not os.access(binary, os.X_OK):
        raise argparse.ArgumentTypeError(f'not executable: {binary}')
    return label, binary


def order(entries, index):
    # Alternating pair order. With N products each starts twice in 2N trials.
    start = (index // 2) % len(entries)
    row = entries[start:] + entries[:start]
    return row[::-1] if index % 2 else row


def launch(app, binary, folder, env, witness):
    command = [str(binary)]
    if app in ('anvil', 'forge'):
        config = folder / 'config.toml'
        config.write_text(f'eva_companion_enabled = false\nascii_organism_enabled = false\n'
                          f'font = "{FONT} 14px"\nscrollback = 5000\n')
        command += ['--config', str(config), '--mode', 'block', '--no-restore', '--execute']
    elif app == 'aether':
        env.update(AETHER_AGENT_WORKSPACE='0', WEBKIT_DISABLE_DMABUF_RENDERER='1', GIO_USE_VFS='local')
        profile = Path(env['XDG_CONFIG_HOME']) / 'aether'
        profile.mkdir(mode=0o700)
        for name, settings in {
            'appearance': dict(theme='aether-default', preferences=dict(
                font_family=FONT, font_size=14, scrollback_rows=5000)),
            'workbench': dict(shared_eva=False, organism=dict(enabled=False)),
        }.items():
            config = profile / (name + '.json')
            config.write_text(json.dumps(settings))
            config.chmod(0o600)
        command += ['--working-directory', env['HOME'], '--no-restore', '--execute']
    elif app in ('ember', 'frost'):
        args = SimpleNamespace(app=app, output=folder, font=FONT + ' 14', binary=binary)
        command = WINIT['prepare_winit'](args, env, witness)
        with (Path(env['XDG_CONFIG_HOME']) / app / 'config.toml').open('a') as config:
            config.write('scrollback_lines = 5000\nascii_organism_enabled = false\n')
            if app == 'ember':
                config.write('app_renderer = "glow"\n')
        return command
    elif app == 'xterm':
        command += ['-fa', FONT, '-fs', '11', '-geometry', '120x40', '-e']
    elif app == 'kitty':
        command += ['--config', 'NONE', '-o', 'font_family=' + FONT, '-o', 'font_size=11',
                    '-o', 'remember_window_size=no', '-o', 'initial_window_width=120c',
                    '-o', 'initial_window_height=40c']
    elif app == 'alacritty':
        command += ['-o', f'font.normal.family="{FONT}"', '-o', 'font.size=11.0',
                    '-o', 'window.dimensions.columns=120', '-o', 'window.dimensions.lines=40', '-e']
    elif app == 'ghostty':
        command += ['--gtk-single-instance=false', '--font-family=' + FONT, '--font-size=11', '-e']
    elif app == 'wezterm':
        command += ['--skip-config', 'start', '--always-new-process', '--']
    return command + witness


def trial(label, binary, folder, count):
    folder.mkdir(mode=0o700)
    env = os.environ.copy()
    for name in ['HOME', 'XDG_CONFIG_HOME', 'XDG_STATE_HOME', 'XDG_DATA_HOME',
                 'XDG_CACHE_HOME', 'XDG_RUNTIME_DIR']:
        path = folder / name.lower()
        path.mkdir(mode=0o700)
        env[name] = str(path)
    env.pop('WAYLAND_DISPLAY', None)
    env.pop('SWAYSOCK', None)
    env.update(GDK_BACKEND='x11', GSK_RENDERER='cairo', LIBGL_ALWAYS_SOFTWARE='1',
               LP_NUM_THREADS='2', GSETTINGS_BACKEND='memory', GTK_A11Y='none',
               LC_ALL='C.UTF-8', SHELL='/bin/sh', ENV='/dev/null', BASH_ENV='/dev/null',
               EVA_COMPANION_MODE='off', JTERM_WORKSPACE_STATE_DIR=str(folder / 'workspace'))
    args = [str(folder), '--samples', str(count), '--stage-timing']
    witness = [sys.executable, str(PIXEL), 'witness', *args, '--await-geometry']
    app = label.split('.')[0]
    command = launch(app, binary, folder, env, witness)
    digest = NATIVE['digest'](binary)
    with (folder / 'application.log').open('x') as log:
        proc = subprocess.Popen(command, env=env, cwd=env['HOME'], stdout=log,
                                stderr=log, start_new_session=True)
        try:
            deadline = time.monotonic() + 90
            window = NATIVE['native_window'](proc.pid, deadline)
            geometry, adjustments = NATIVE['calibrate'](window, folder / 'pixel-grid', deadline,
                                                        False, wait_for_pty=True)
            subprocess.run(['xdotool', 'windowfocus', '--sync', window], check=True, timeout=4)
            NATIVE['save'](folder / 'setup.json', dict(command=command, geometry=geometry,
                adjustments=adjustments, label=label, binary_sha256=digest,
                font_setting='application default' if app == 'wezterm' else FONT + (
                    ' 14px' if app in ('anvil', 'forge', 'aether', 'ember', 'frost') else ' 11')))
            (folder / 'pixel-begin').touch()
            subprocess.run([sys.executable, str(PIXEL), 'measure', *args, '--window-id', window,
                            '--host-pid', str(proc.pid), '--binary-sha256', digest,
                            '--display-kind', 'xvfb', '--output', str(folder / 'measurement.json')],
                           check=True, timeout=count * 2.1 + 35)
        finally:
            if proc.poll() is None:
                try:
                    os.killpg(proc.pid, signal.SIGTERM)
                    proc.wait(timeout=4)
                except subprocess.TimeoutExpired:
                    os.killpg(proc.pid, signal.SIGKILL)
                    proc.wait()
                except ProcessLookupError:
                    proc.wait()


def summary(folder, plan):
    rows = []
    for name, label, digest in plan:
        directory = folder / name
        row = dict(trial=name, label=label, sha256=digest, status='incomplete')
        path = directory / 'measurement.json'
        if path.exists():
            try:
                data = json.loads(path.read_text())
            except (OSError, ValueError):
                data = {}
            # The observer exits nonzero for a missed transition. Its receipt
            # survives even though the worker never creates a success marker.
            if not isinstance(data, dict) or data.get('expected_executable_sha256') != digest:
                data = {}
            if data.get('status') == 'failed' or 'failure' in data:
                row.update(status='failed', error=data.get('error'), failure=data.get('failure'))
            elif data.get('status') == 'ok' and (directory / 'done').exists():
                row.update({k: data[k] for k in ('median_ms', 'p95_ms', 'p99_ms', 'status')})
                row['samples'] = len(data['elapsed_ns'])
                row['median_pty_ms'] = statistics.median(
                    x['pty_key_read_ns'] - x['key_injected_ns'] for x in data['stage_timing']) / 1e6
        rows.append(row)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('apps', nargs='+', type=target)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--rounds', type=int, default=2)
    parser.add_argument('--samples', type=int, default=100)
    parser.add_argument('--single', action='store_true', help=argparse.SUPPRESS)
    args = parser.parse_args()
    folder = args.output.resolve()
    paths = dict(args.apps)
    if len(paths) != len(args.apps) or args.rounds < 1 or not 1 <= args.samples <= 10000:
        parser.error('use unique labels, positive rounds and 1..10000 samples')
    if args.single:
        if len(paths) != 1:
            parser.error('trial requires a single app')
        # A session host can start a new process group. Adopt descendants
        # only in this dedicated worker and always wait for the GUI first.
        if Path(sys.argv[0]).resolve() != Path(__file__).resolve():
            raise RuntimeError('run single trials in a dedicated worker')
        helper = runpy.run_path(str(HERE / 'native-resource-processes.py'))
        if helper['owned_child_pids']():
            raise RuntimeError('trial worker already has child processes')
        helper['enable_subreaper']()
        try:
            trial(*args.apps[0], folder, args.samples)
        finally:
            teardown = helper['reap_owned_helpers']()
            if folder.is_dir():
                NATIVE['save'](folder / 'teardown.json', teardown)
            if teardown['remaining']:
                raise RuntimeError('trial helpers still running')
        return
    folder.mkdir(parents=True, mode=0o700)
    digests = {k: NATIVE['digest'](v) for k, v in paths.items()}
    plan = [(f'{i:03d}-{label}', label, digests[label])
            for i in range(args.rounds) for label in order(list(paths), i)]
    NATIVE['save'](folder / 'plan.json', plan)
    for name, label, _ in plan:
        print(name, flush=True)
        with (folder / (name + '.log')).open('x') as log:
            result = subprocess.run(['xvfb-run', '-a', '-s', '-noreset -screen 0 2560x1600x24',
                'dbus-run-session', '--', sys.executable, str(Path(__file__).resolve()),
                '--single', '--samples', str(args.samples), '--output', str(folder / name),
                f'{label}={paths[label]}'], stdout=log, stderr=log)
            if result.returncode == 0:
                (folder / name / 'done').touch()
        rows = summary(folder, plan)
        NATIVE['save'](folder / 'summary.json', rows)
    return int(any(row['status'] != 'ok' for row in rows))


if __name__ == '__main__':
    sys.exit(main())
