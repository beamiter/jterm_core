#!/usr/bin/env python3
"""Run matched GTK DSR, software-pixel and two-pane flood experiments."""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import runpy
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import termios
import time
import tty

PERFORMANCE = Path(__file__).resolve().parent
SHA = re.compile(r'[0-9a-f]{40}')


def digest(path):
    with path.open('rb') as source:
        value = hashlib.sha256()
        for chunk in iter(lambda: source.read(1024 * 1024), b''):
            value.update(chunk)
    return value.hexdigest()


def save(path, record):
    temporary = path.with_suffix(path.suffix + '.next')
    temporary.write_text(json.dumps(record, indent=2, sort_keys=True) + '\n')
    temporary.replace(path)


def wait_json(path, deadline):
    while time.monotonic() < deadline:
        if path.is_file() and path.stat().st_size:
            return json.loads(path.read_text())
        time.sleep(.05)
    raise TimeoutError(f'no complete JSON observation at {path}')


def dsr_witness(args):
    module = runpy.run_path(str(PERFORMANCE / 'terminal-baseline.py'))
    original = termios.tcgetattr(0)
    try:
        tty.setraw(0)
        # Exercise the same fallback fonts and history path before calibrating.
        sys.stdout.buffer.write(module['WORKLOAD'])
        sys.stdout.buffer.flush()
        deadline = time.monotonic() + 30
        previous = None
        while not (args.output / 'begin').exists():
            if time.monotonic() >= deadline:
                raise TimeoutError('DSR foreground geometry was not confirmed')
            geometry = list(os.get_terminal_size(0))
            if geometry != previous:
                save(args.output / 'geometry.json', geometry)
                previous = geometry
            time.sleep(.02)
        pid = int((args.output / 'host-pid').read_text())
        sys.argv = [str(PERFORMANCE / 'terminal-baseline.py'), '--host', args.app,
                    '--host-pid', str(pid), '--revision', args.source_revision,
                    '--binary-sha256', args.binary_sha256, '--samples', str(args.samples),
                    '--output', str(args.output / 'measurement.pending.json')]
        module['main']()
        (args.output / 'measurement.pending.json').replace(args.output / 'measurement.json')
        deadline = time.monotonic() + 10
        while not (args.output / 'trial-observed').exists() and time.monotonic() < deadline:
            time.sleep(.02)
    finally:
        termios.tcsetattr(0, termios.TCSANOW, original)


def native_window(pid, deadline):
    while time.monotonic() < deadline:
        found = subprocess.run(['xdotool', 'search', '--onlyvisible', '--pid', str(pid)],
                               capture_output=True, text=True, timeout=max(.1, deadline - time.monotonic()))
        if found.returncode == 0:
            return found.stdout.splitlines()[-1]
        time.sleep(.05)
    raise TimeoutError('the native application window did not appear')


def calibrate(window, geometry_file, deadline, split, *, wait_for_pty=False):
    stable = 0
    observations = []
    while time.monotonic() < deadline:
        if not geometry_file.exists():
            time.sleep(.05)
            continue
        columns, rows = json.loads(geometry_file.read_text())
        geometry = subprocess.check_output(['xdotool', 'getwindowgeometry', '--shell', window],
                                           text=True, timeout=max(.1, deadline - time.monotonic()))
        fields = dict(line.split('=', 1) for line in geometry.splitlines())
        width, height = int(fields['WIDTH']), int(fields['HEIGHT'])
        if (columns, rows) == (120, 40):
            stable += 1
            if stable == 5:
                return geometry, observations
        else:
            stable = 0
            dx, dy = 120 - columns, 40 - rows
            width += dx * (1 if abs(dx) <= 2 else 16 if split else 8)
            height += dy * (1 if abs(dy) <= 1 else 16)
            if not (500 <= width <= 3000 and 300 <= height <= 1700):
                raise ValueError('the requested grid exceeds the configured virtual screen')
            observations.append({'grid': [columns, rows], 'next_window': [width, height]})
            subprocess.run(['xdotool', 'windowsize', '--sync', window, str(width), str(height)],
                           check=True, timeout=max(.1, deadline - time.monotonic()))
            if wait_for_pty and (abs(dx) > 2 or abs(dy) > 1):
                # Don't apply a large correction twice while the host is
                # still delivering its previous SIGWINCH to the PTY.
                # A cold WebKit process can acknowledge the first resize
                # several seconds later. Repeating a full correction against
                # the old PTY size overshoots and can oscillate indefinitely.
                while (time.monotonic() < deadline
                       and json.loads(geometry_file.read_text()) == [columns, rows]):
                    time.sleep(.05)
        time.sleep(.15)
    raise TimeoutError('an actual stable 120x40 foreground PTY was not established')


def ancestry(pid, owner):
    result = []
    for _ in range(32):
        stat = Path(f'/proc/{pid}/stat').read_text()
        parent = int(stat[stat.rfind(')') + 2:].split()[1])
        result.append({'pid': pid, 'parent': parent})
        if pid == owner:
            return result
        if parent <= 1:
            break
        pid = parent
    raise ValueError('the flood PTY does not belong to the measured desktop process')


def trial(args):
    args.output.mkdir(parents=True, exist_ok=False)
    if digest(args.binary) != args.binary_sha256:
        raise ValueError('the trial binary differs from the recorded build')
    record = {'schema': 'jterm-gtk-native-trial/v1', 'status': 'failed',
              'probe': args.probe, 'app': args.app, 'source_revision': args.source_revision,
              'core_revision': args.core_revision, 'binary_sha256': args.binary_sha256,
              'samples_requested': args.samples, 'script_sha256': digest(Path(__file__)),
              'workload': args.workload, 'bytes_per_second': args.rate,
              'duration_seconds': args.seconds, 'font_requested': args.font,
              'cpu_affinity': sorted(os.sched_getaffinity(0)),
              'scope': 'Xvfb native PTY/parser or software root readback; physical presentation unavailable'}
    environment = os.environ.copy()
    for name, directory in [('HOME', 'home'), ('XDG_CONFIG_HOME', 'config'),
                            ('XDG_DATA_HOME', 'data'), ('XDG_CACHE_HOME', 'cache'),
                            ('XDG_RUNTIME_DIR', 'runtime')]:
        path = args.output / directory
        path.mkdir(mode=0o700)
        environment[name] = str(path)
    environment.update(GDK_BACKEND='x11', GSK_RENDERER='cairo', LIBGL_ALWAYS_SOFTWARE='1')
    configuration = args.output / 'configuration.toml'
    configuration.write_text('eva_companion_enabled = false\nfont = ' + json.dumps(args.font) + '\n')
    pixel_tool = PERFORMANCE / 'terminal-key-to-pixel.py'
    flood = args.probe == 'flood'
    witness = [sys.executable, str(pixel_tool), 'witness', str(args.output),
               '--samples', str(args.samples), '--stage-timing', '--await-geometry']
    if args.probe == 'dsr':
        witness = [sys.executable, str(Path(__file__)), 'dsr-witness', '--app', args.app,
                   '--output', str(args.output), '--samples', str(args.samples),
                   '--source-revision', args.source_revision, '--binary-sha256', args.binary_sha256]
    if flood:
        shell = args.output / 'flood-shell'
        producer = [sys.executable, str(PERFORMANCE / 'flood-fixture.py'), '--workload', args.workload,
                    '--bytes-per-second', str(args.rate), '--seconds', str(args.seconds),
                    '--report', str(args.output / 'flood.json')]
        shell.write_text('#!/bin/sh\nprintf "%s" "$$" > ' + shlex.quote(str(args.output / 'flood-pid')) +
                         '\nwhile ! test -s ' + shlex.quote(str(args.output / 'flood-begin')) +
                         '; do sleep 0.01; done\nexec ' + shlex.join(producer) + '\n')
        shell.chmod(0o755)
        with configuration.open('a') as config:
            config.write('shell = ' + json.dumps(str(shell)) + '\n')
    command = [str(args.binary), '--config', str(configuration), '--mode', 'block',
               '--no-restore', '--execute', *witness]
    record['command'] = command
    process = None
    with (args.output / 'application.log').open('w') as log:
        try:
            process = subprocess.Popen(command, env=environment, stdout=log, stderr=log, start_new_session=True)
            (args.output / 'host-pid').write_text(str(process.pid))
            deadline = time.monotonic() + 28
            window = native_window(process.pid, deadline)
            subprocess.run(['xdotool', 'windowfocus', '--sync', window], check=True)
            if flood:
                subprocess.run(['xdotool', 'key', '--window', window, 'ctrl+shift+e'], check=True)
                while not (args.output / 'flood-pid').exists() and time.monotonic() < deadline:
                    time.sleep(.05)
                flood_pid = int((args.output / 'flood-pid').read_text())
                record['flood_ancestry'] = ancestry(flood_pid, process.pid)
            geometry_file = args.output / ('geometry.json' if args.probe == 'dsr' else 'pixel-grid')
            geometry, adjustments = calibrate(window, geometry_file, deadline, flood)
            record.update(window=window, title=subprocess.check_output(['xdotool', 'getwindowname', window], text=True).strip(),
                          geometry=geometry, geometry_adjustments=adjustments,
                          font_resolved=subprocess.check_output(['fc-match', args.font], text=True).strip(),
                          configuration_sha256=digest(configuration))
            if flood:
                # Directional focus requires both split allocations to exist.
                subprocess.run(['xdotool', 'key', '--window', window, 'ctrl+alt+Left'], check=True)
                fields = dict(line.split('=', 1) for line in geometry.splitlines())
                focus_point = [int(fields['WIDTH']) // 3, int(fields['HEIGHT']) // 2]
                subprocess.run(['xdotool', 'mousemove', '--window', window, *map(str, focus_point), 'click', '1'], check=True)
                record['foreground_focus_click'] = focus_point
                time.sleep(.15)
            subprocess.run(['import', '-window', window, str(args.output / 'window.png')], check=True, timeout=10)
            if flood:
                (args.output / 'flood-begin').write_text('go')
            (args.output / ('begin' if args.probe == 'dsr' else 'pixel-begin')).write_text('go')
            if args.probe == 'dsr':
                measurement = wait_json(args.output / 'measurement.json', time.monotonic() + args.timeout)
            else:
                observer = [sys.executable, str(pixel_tool), 'measure', str(args.output), '--samples', str(args.samples),
                            '--stage-timing', '--window-id', window, '--host-pid', str(process.pid),
                            '--binary-sha256', args.binary_sha256, '--output', str(args.output / 'measurement.json'),
                            '--display-kind', 'xvfb']
                observed = subprocess.run(observer, env=environment, capture_output=True, text=True, timeout=args.timeout)
                (args.output / 'observer.log').write_text(observed.stdout + observed.stderr)
                measurement = json.loads((args.output / 'measurement.json').read_text())
            record['measurement_status'] = measurement['status']
            if measurement['status'] != 'ok':
                record['measurement_error'] = measurement.get('error', 'the measurement failed')
            if flood:
                record['flood'] = wait_json(args.output / 'flood.json', time.monotonic() + args.seconds + 20)
                if record['flood']['status'] != 'completed':
                    raise ValueError('the flood producer did not finish its public workload')
                if measurement['status'] == 'ok' and record['flood'].get('clock_identity'):
                    witness = json.loads((args.output / 'pixel-ready').read_text())
                    if witness.get('clock_identity') != record['flood']['clock_identity']:
                        raise ValueError('flood and input clocks do not share the recorded identity')
                    start = record['flood']['started_monotonic_ns']
                    end = record['flood']['finished_monotonic_ns']
                    stages = measurement['stage_timing']
                    inside = sum(start <= row['key_injected_ns'] <= row['pixel_seen_ns'] <= end for row in stages)
                    record['flood_input_overlap'] = {'measured_samples': len(stages),
                                                     'inside_producer_interval': inside,
                                                     'outside_producer_interval': len(stages) - inside}
                    if inside != len(stages):
                        raise ValueError('input samples extended outside the recorded flood interval')
            if measurement['status'] != 'ok':
                raise ValueError(record['measurement_error'])
            (args.output / 'trial-observed').write_text('go')
            if digest(args.binary) != args.binary_sha256:
                raise ValueError('the measured binary changed during the trial')
            record['status'] = 'passed'
        except (OSError, ValueError, subprocess.SubprocessError, TimeoutError) as error:
            record['error'] = str(error)
        finally:
            if process is not None and process.poll() is None:
                os.killpg(process.pid, signal.SIGTERM)
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait()
            save(args.output / 'trial.json', record)
    return int(record['status'] != 'passed')


def fingerprint(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


def container_state(active):
    name = active['container_name']
    result = subprocess.run(['docker', 'inspect', '--type', 'container', name],
                            capture_output=True, text=True)
    if result.returncode:
        if result.returncode == 1 and result.stderr.strip().endswith(f'No such container: {name}'):
            return None
        result.check_returncode()
    (container,) = json.loads(result.stdout)
    if container['Config']['Labels'].get('org.jterm.trial') != active['fingerprint']:
        raise ValueError(f'container {name} belongs to a different execution')
    if active.get('container_id', container['Id']) != container['Id']:
        raise ValueError(f'container {name} was replaced')
    return container


def finalize(manifest, record, active, state):
    directory = Path(active['directory'])
    result = directory / 'trial.json'
    evidence = active['expected_trial']
    observed = json.loads(result.read_text()) if result.is_file() else {}
    row = {'id': active['id'], 'attempt': active['attempt'], 'directory': str(directory),
           'status': 'interrupted', 'exit_code': None}
    if state is not None:
        row['container_id'] = active['container_id']
        row['exit_code'] = state['ExitCode']
        row['status'] = 'failed'
        if not state['ExitCode'] and observed.get('status') == 'passed':
            if any(observed.get(key) != value for key, value in evidence.items()):
                raise ValueError(f'trial identity differs in {result}')
            if json.loads((directory / 'measurement.json').read_text()).get('status') != 'ok':
                raise ValueError(f'trial has no successful measurement in {directory}')
            artifacts = ['trial.json', 'measurement.json']
            if evidence['probe'] == 'flood':
                artifacts.append('flood.json')
            row['artifact_sha256'] = {name: digest(directory / name) for name in artifacts}
            row['status'] = 'passed'
        record['cleanup'] = active
    record['trials'].append(row)
    record.pop('active')
    save(manifest, record)
    cleanup_container(manifest, record)
    return row


def cleanup_container(manifest, record):
    if active := record.get('cleanup'):
        container = container_state(active)
        if container:
            if container['State']['Status'] != 'exited':
                raise ValueError('recorded trial container has not exited')
            subprocess.run(['docker', 'rm', container['Id']], check=True, stdout=subprocess.DEVNULL)
        record.pop('cleanup')
        save(manifest, record)


def finish_active(manifest, record, output):
    active = record['active']
    container = container_state(active)
    if container is None:
        if active.get('container_id') or Path(active['directory']).exists():
            # A removed container cannot supply its final exit status.
            return finalize(manifest, record, active, None)
        created = subprocess.run(active['command'], capture_output=True, text=True)
        container = container_state(active)
        if container is None:
            created.check_returncode()
            raise ValueError('created trial container is missing')
    active['container_id'] = container['Id']
    save(manifest, record)
    if container['State']['Status'] == 'created':
        subprocess.run(['docker', 'start', container['Id']], check=True, stdout=subprocess.DEVNULL)
        container = container_state(active)
    if container is not None and container['State']['Status'] == 'running':
        subprocess.run(['docker', 'wait', container['Id']], check=True, stdout=subprocess.DEVNULL)
        container = container_state(active)
    if container is None or container['State']['Status'] != 'exited':
        raise ValueError('trial exit has not been observed')
    with (output / f"{active['id']}-attempt-{active['attempt']}.log").open('wb') as log:
        subprocess.run(['docker', 'logs', container['Id']], stdout=log,
                       stderr=subprocess.STDOUT, check=True)
    return finalize(manifest, record, active, container['State'])


def completed_trials(record):
    complete = set()
    required = {'trial.json', 'measurement.json'}
    if record['inputs']['probe'] == 'flood':
        required.add('flood.json')
    for row in record['trials']:
        if row['status'] == 'passed' and row['exit_code'] == 0:
            root = Path(row['directory'])
            hashes = row['artifact_sha256']
            if set(hashes) != required or any(
                digest(root / name) != expected for name, expected in hashes.items()
            ):
                raise ValueError(f"recorded artifacts changed for {row['id']}")
            complete.add(row['id'])
    return complete


def freeze_tools(output, hashes):
    snapshot = output / 'tools'
    if not snapshot.exists():
        with tempfile.TemporaryDirectory(dir=output) as temporary:
            pending = Path(temporary) / 'tools'
            pending.mkdir()
            for name in hashes:
                shutil.copyfile(PERFORMANCE / name, pending / name)
            if any(digest(pending / name) != expected for name, expected in hashes.items()):
                raise ValueError('benchmark tools changed while freezing')
            pending.rename(snapshot)
    if any(digest(snapshot / name) != expected for name, expected in hashes.items()):
        raise ValueError('recorded benchmark tool snapshot changed')
    return snapshot


def matrix(args):
    for name in ['output', 'venv', 'python_root', 'baseline', 'candidate']:
        setattr(args, name, getattr(args, name).resolve())
    args.output.mkdir(parents=True, exist_ok=True)
    with (args.output / '.matrix.lock').open('a') as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise ValueError('this output directory is owned by a live matrix operator') from error
        return matrix_locked(args)


def matrix_locked(args):
    builds = {name: json.loads(path.read_text()) for name, path in [('baseline', args.baseline), ('candidate', args.candidate)]}
    for build in builds.values():
        if (build['status'] != 'passed' or build['project'] != args.app
                or not SHA.fullmatch(build['source_revision']) or not SHA.fullmatch(build['core_revision'])):
            raise ValueError('matrix inputs require successful immutable production build receipts')
    image = subprocess.check_output(['docker', 'image', 'inspect', args.image, '--format', '{{.Id}}'], text=True).strip()
    files = [Path(__file__).name, 'terminal-baseline.py', 'terminal-key-to-pixel.py', 'flood-fixture.py']
    hashes = {name: digest(PERFORMANCE / name) for name in files}
    identity = {'app': args.app, 'probe': args.probe, 'rounds': args.rounds, 'round_offset': args.round_offset, 'samples': args.samples,
                'workloads': args.workloads, 'variants': args.variants, 'cpu_set': getattr(args, 'cpu_set', None), 'rate': args.rate, 'seconds': args.seconds, 'font': args.font,
                'image': image, 'builds': builds, 'tools_sha256': hashes,
                'venv': str(args.venv), 'python_root': str(args.python_root),
                'observer_python_sha256': digest(args.venv / 'bin/python')}
    manifest = args.output / 'matrix.json'
    record = {'schema': 'jterm-gtk-native-matrix/v2', 'inputs': identity, 'trials': []}
    if manifest.exists():
        record = json.loads(manifest.read_text())
        if record.get('schema') != 'jterm-gtk-native-matrix/v2' or record['inputs'] != identity:
            raise ValueError('resume requires the original schema and exact matrix inputs')
    snapshot = freeze_tools(args.output, hashes)
    identify = runpy.run_path(str(snapshot / 'terminal-baseline.py'))['process_identity']
    record['operator'] = identify(os.getpid())
    record['operator']['command'] = sys.argv
    record['status'] = 'running'
    save(manifest, record)
    cleanup_container(manifest, record)
    if 'active' in record:
        recovered = finish_active(manifest, record, args.output)
        print(recovered['id'], recovered['status'], '(recovered)', flush=True)
    complete = completed_trials(record)
    workloads = args.workloads if args.probe == 'flood' else ['none']
    for round_number in range(args.round_offset, args.round_offset + args.rounds):
        for workload in workloads:
            for variant in (['baseline', 'candidate'] if round_number % 2 == 0 else ['candidate', 'baseline']):
                if variant not in args.variants:
                    continue
                identifier = f'{round_number:02d}-{workload}-{variant}'
                if identifier in complete:
                    continue
                attempt = sum(row['id'] == identifier for row in record['trials'])
                directory = args.output / f'{identifier}-attempt-{attempt}'
                build = builds[variant]
                metadata = build['binaries'][args.app]
                binary = Path(metadata['path'])
                key = fingerprint([str(args.output), identity, identifier, attempt])
                container = f'jterm-bench-{key[:32]}'
                cpu_options = ['--cpuset-cpus', args.cpu_set] if getattr(args, 'cpu_set', None) else []
                command = ['docker', 'create', *cpu_options, '--init', '--name', container,
                           '--label', f'org.jterm.trial={key}', '--user', f'{os.getuid()}:{os.getgid()}',
                           '-v', str(args.output) + ':' + str(args.output),
                           '-v', str(binary.parent) + ':' + str(binary.parent) + ':ro',
                           '-v', str(snapshot) + ':' + str(snapshot) + ':ro',
                           '-v', str(args.venv) + ':' + str(args.venv) + ':ro',
                           '-v', str(args.python_root) + ':' + str(args.python_root) + ':ro',
                           '-v', '/usr/bin/xprop:/usr/local/bin/xprop:ro', image,
                           'xvfb-run', '-a', '-s', '-screen 0 3200x1800x24 -nolisten tcp',
                           'dbus-run-session', '--', str(args.venv / 'bin/python'), str(snapshot / Path(__file__).name), 'trial',
                           '--app', args.app, '--probe', args.probe, '--binary', str(binary),
                           '--binary-sha256', metadata['sha256'],
                           '--source-revision', build['source_revision'], '--core-revision', build['core_revision'],
                           '--output', str(directory), '--samples', str(args.samples), '--workload', workload,
                           '--rate', str(args.rate), '--seconds', str(args.seconds), '--font', args.font]
                expected_trial = {'app': args.app, 'probe': args.probe, 'source_revision': build['source_revision'],
                                  'core_revision': build['core_revision'], 'binary_sha256': metadata['sha256'],
                                  'samples_requested': args.samples, 'workload': workload,
                                  'bytes_per_second': args.rate, 'duration_seconds': args.seconds,
                                  'font_requested': args.font, 'script_sha256': hashes[Path(__file__).name]}
                record['active'] = {'id': identifier, 'attempt': attempt, 'directory': str(directory),
                                    'container_name': container, 'fingerprint': key, 'command': command,
                                    'expected_trial': expected_trial}
                save(manifest, record)
                row = finish_active(manifest, record, args.output)
                print(identifier, row['status'], flush=True)
    passed = completed_trials(record)
    expected = args.rounds * len(workloads) * len(args.variants)
    record['status'] = 'complete' if len(passed) == expected else 'partial'
    save(manifest, record)
    return int(len(passed) != expected)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    runner = commands.add_parser('matrix')
    runner.add_argument('--app', choices=['anvil', 'forge'], required=True)
    runner.add_argument('--baseline', type=Path, required=True)
    runner.add_argument('--candidate', type=Path, required=True)
    runner.add_argument('--output', type=Path, required=True)
    runner.add_argument('--venv', type=Path, required=True)
    runner.add_argument('--python-root', type=Path, required=True)
    runner.add_argument('--image', default='five-native-gpu-runtime:ubuntu24-f243b9e')
    runner.add_argument('--probe', choices=['dsr', 'pixel', 'flood'], required=True)
    runner.add_argument('--rounds', type=int, default=3)
    runner.add_argument('--round-offset', type=int, default=0, help='continue alternating order from an earlier series')
    runner.add_argument('--samples', type=int, default=200)
    runner.add_argument('--workloads', nargs='+', choices=['ascii', 'sgr', 'unicode'], default=['ascii', 'sgr', 'unicode'])
    runner.add_argument('--variants', nargs='+', choices=['baseline', 'candidate'], default=['baseline', 'candidate'])
    runner.add_argument('--cpu-set', help='Docker CPU set for the compositor, application and observer')
    runner.add_argument('--rate', type=int, default=1024 * 1024)
    runner.add_argument('--seconds', type=float, default=15)
    runner.add_argument('--font', default='DejaVu Sans Mono 12')
    native = commands.add_parser('trial')
    native.add_argument('--app', required=True)
    native.add_argument('--probe', choices=['dsr', 'pixel', 'flood'], required=True)
    native.add_argument('--binary', type=Path, required=True)
    native.add_argument('--binary-sha256', required=True)
    native.add_argument('--source-revision', required=True)
    native.add_argument('--core-revision', required=True)
    native.add_argument('--output', type=Path, required=True)
    native.add_argument('--samples', type=int, required=True)
    native.add_argument('--workload', choices=['none', 'ascii', 'sgr', 'unicode'], default='none')
    native.add_argument('--rate', type=int, default=1024 * 1024)
    native.add_argument('--seconds', type=float, default=15)
    native.add_argument('--font', default='DejaVu Sans Mono 12')
    native.add_argument('--timeout', type=float, default=300)
    witness = commands.add_parser('dsr-witness')
    witness.add_argument('--app', required=True)
    witness.add_argument('--output', type=Path, required=True)
    witness.add_argument('--samples', type=int, required=True)
    witness.add_argument('--source-revision', required=True)
    witness.add_argument('--binary-sha256', required=True)
    args = parser.parse_args()
    if args.command == 'matrix' and (not 1 <= args.rounds <= 100 or args.round_offset < 0 or not 1 <= args.samples <= 10000 or args.rate < 0 or not 0 < args.seconds <= 86400):
        parser.error('invalid rounds, samples, rate or duration')
    if args.command == 'matrix' and (len(set(args.variants)) != len(args.variants)
                                     or len(set(args.workloads)) != len(args.workloads)):
        parser.error('each variant and workload can be requested once')
    if args.command != 'dsr-witness' and args.probe == 'dsr' and args.samples < 20:
        parser.error('DSR experiments require at least 20 samples')
    if args.command == 'trial' and args.probe == 'flood' and args.workload == 'none':
        parser.error('flood trials require a public workload')
    if args.command == 'dsr-witness':
        return dsr_witness(args)
    return matrix(args) if args.command == 'matrix' else trial(args)


if __name__ == '__main__':
    sys.exit(main())
