#!/usr/bin/env python3
"""Measure real GTK command-palette keyboard readiness in a private desktop."""
import argparse
import importlib.util
import json
import math
import os
from pathlib import Path
import select
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
CREATION = HERE.parent / 'eva-draft' / 'creation'
sys.dont_write_bytecode = True

def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    value = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(value)
    return value

support = module('palette_creation_support', CREATION / 'run.py')
gtk = module('palette_gtk_support', CREATION / 'gtk_ui.py')
native = support.native

def write(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n')

def quantiles(values):
    ordered = sorted(values)
    return {'count': len(values), 'median_ms': statistics.median(values),
            'p95_ms': ordered[max(0, math.ceil(len(values) * .95) - 1)], 'max_ms': max(values)}

def rss(pid):
    for line in Path(f'/proc/{pid}/status').read_text().splitlines():
        if line.startswith('VmRSS:'):
            return int(line.split()[1]) * 1024
    raise RuntimeError('The actual GUI has no RSS observation')

def run(args):
    args.output.mkdir(parents=True, mode=0o700)
    report = {'schema': 'native-palette-readiness/v1', 'passed': False, 'app': args.app,
              'samples': [], 'warmups': [], 'scope': {'display': 'private Xvfb',
              'timing': 'monotonic keyboard dispatch to owned AT-SPI readiness',
              'included_overhead': ['xdotool subprocess', 'AT-SPI observer request'],
              'observer': args.observer,
              'provider_actions_requested': 0, 'command_actions_requested': 0}}
    if args.observer == 'subprocess':
        report['scope']['included_overhead'][-1] = 'AT-SPI probe subprocess'
    report['scope']['poll_interval_ms'] = args.poll_interval * 1000
    trace = (args.output / 'events.jsonl').open('w')
    def event(name, **data):
        trace.write(json.dumps({'event': name, 'monotonic_ns': time.monotonic_ns(), **data}) + '\n')
        trace.flush()
    session = None
    observer = None
    observer_log = None
    probe_rows = []
    temporary = tempfile.TemporaryDirectory(prefix='palette-native-')
    try:
        sys.path.insert(0, str(args.coordinator_source / 'tests'))
        from native_windows import NativeSession, edit_setting
        report['source_before'] = support.family.identity(args.repo, args.app)
        native.require(not report['source_before']['dirty'], 'The candidate GUI source must remain clean')
        report['build'] = native.build_receipt(args.build_receipt, args.binary, args.app, args.output)
        report['driver_sha256'] = native.digest(__file__)
        driver = args.output / 'driver'
        driver.mkdir()
        shutil.copytree(CREATION.parent, driver / 'eva-draft', ignore=shutil.ignore_patterns('__pycache__'))
        (driver / 'palette-native').mkdir()
        shutil.copyfile(__file__, driver / 'palette-native/run.py')
        shutil.copyfile(HERE / 'observer.py', driver / 'palette-native/observer.py')
        identity_path = args.build_receipt.with_suffix('.identity.json')
        if identity_path.is_file():
            identity = json.loads(identity_path.read_text())
            native.require(identity.get('executable_sha256') == report['build']['executable_sha256']
                           and identity.get('cargo_receipt_sha256') == native.digest(args.build_receipt)
                           and identity.get('commit') == report['source_before']['commit']
                           and identity.get('manifest_sha256') == report['source_before']['manifest_sha256']
                           and identity.get('lock_sha256') == report['source_before']['lock_sha256'],
                           'Candidate build identity differs from the actual source or executable')
            shutil.copyfile(identity_path, args.output / 'desktop-build.identity.json')
        report['support_sha256'] = {str(path): native.digest(path) for path in
            (HERE / 'observer.py', CREATION / 'run.py', CREATION / 'gtk_ui.py', CREATION.parent / 'native.py',
             args.coordinator_source / 'tests/native_windows.py')}
        prior = os.environ.get('EVA_NATIVE_ARCHIVE_DIR')
        os.environ['EVA_NATIVE_ARCHIVE_DIR'] = temporary.name
        try:
            session = native.private_session_type(NativeSession, edit_setting)(SimpleNamespace(
                host=[(args.app, args.binary)], daemon=args.daemon, wm=args.wm, shell=None,
                renderer='cairo', compositor='glx', screen='1600x1050', frame_sync=True,
                task_canvas=False, performance_run=True, aether_fixtures=None))
        finally:
            if prior is None:
                os.environ.pop('EVA_NATIVE_ARCHIVE_DIR', None)
            else:
                os.environ['EVA_NATIVE_ARCHIVE_DIR'] = prior
        report['configuration'] = gtk.configure_session(session, args.app)
        shutil.copyfile(report['configuration']['config'], args.output / 'initial-config.toml')
        session.start_display()
        report['wm'] = native.wm_environment_receipt(session, args.output)
        report['accessibility'] = gtk.start_accessibility(session)
        session.launch_host(0, instance='palette')
        report['gui'] = native.process_identity(session, 'palette', args.app)
        native.require(report['gui']['exe_sha256'] == report['build']['executable_sha256'], 'Live GUI differs from its Cargo receipt')
        pid = report['gui']['pid']
        title = 'Command Palette' if args.app == 'forge' else 'Palette'
        query = '>ask eva'
        def read_observer():
            native.require(bool(select.select([observer.stdout], [], [], 7)[0]), 'Persistent observer timed out')
            line = observer.stdout.readline(1024 * 1024)
            native.require(bool(line) and line.endswith('\n'), 'Persistent observer closed or exceeded its response bound')
            return json.loads(line)
        if args.observer == 'persistent':
            observer_log = (args.output / 'observer.log').open('w')
            observer = subprocess.Popen([gtk.SYSTEM_PYTHON, str(HERE / 'observer.py'), str(pid)],
                env=session.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=observer_log,
                text=True, bufsize=1, start_new_session=True)
            ready = read_observer()
            native.require(ready == {'ready': True, 'pid': pid}, 'Persistent observer did not acknowledge the exact GUI')
            report['observer_process'] = {'pid': observer.pid, 'ready': ready}
        def probe(request):
            probe_started = time.monotonic_ns()
            if observer is None:
                result = session.command(gtk.SYSTEM_PYTHON, str(CREATION / 'gtk_ui.py'), '--probe', str(pid),
                                         json.dumps(request), timeout=7)
                value = json.loads(result.stdout)
            else:
                observer.stdin.write(json.dumps({'palette': title, 'state': request.get('state', 'closed')}) + '\n')
                observer.stdin.flush()
                value = read_observer()
            native.require(value['pid'] == pid and all(row['pid'] == pid for row in value['nodes']), 'Palette probe changed GUI owner')
            probe_rows.append({'request': request, 'response': value, 'started_ns': probe_started,
                               'monotonic_ns': time.monotonic_ns()})
            return value['nodes']
        def opened():
            if observer is not None:
                nodes = probe({'state': 'opened'})
                return any(row['name'] == title for row in nodes) and sum(row['editable'] and row['focused'] for row in nodes) == 1
            headings = probe({'name': title})
            editors = probe({'kind': 'editable', 'focused': True})
            return bool(headings) and len(editors) == 1
        def filtered():
            if observer is not None:
                nodes = probe({'state': 'filtered'})
                editors = [row for row in nodes if row['editable'] and row['focused']]
                actions = [row for row in nodes if row['role'] == 'list item']
                return (len(editors) == 1 and editors[0]['text'] == query
                        and len(actions) == 1 and actions[0]['name'] == 'Ask Eva'
                        and any(row['name'] == 'Ask Eva' and row['role'] == 'label' for row in nodes))
            editors = probe({'kind': 'editable', 'focused': True})
            rows = probe({'name': 'Ask Eva', 'role': 'label'})
            return len(editors) == 1 and editors[0].get('text') == query and bool(rows)
        def wait_ready(label, read):
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                if read():
                    return
                time.sleep(args.poll_interval)
            raise RuntimeError('Timed out waiting for ' + label)
        for index in range(args.warmups + args.samples):
            phase = 'warmup' if index < args.warmups else 'measured'
            event('cycle_started', index=index, phase=phase)
            native.require(native.process_identity(session, 'palette', args.app) == report['gui'], 'GUI identity changed between cycles')
            started = time.monotonic_ns()
            session.command('xdotool', 'key', '--clearmodifiers', 'ctrl+shift+p')
            wait_ready('owned command palette and focused editor', opened)
            opened_ns = time.monotonic_ns()
            typed = time.monotonic_ns()
            session.command('xdotool', 'type', '--clearmodifiers', '--delay', '0', '--', query)
            wait_ready('exact Eva query and visible matching action', filtered)
            filtered_ns = time.monotonic_ns()
            row = {'index': index, 'open_ms': (opened_ns-started)/1e6, 'query_ms': (filtered_ns-typed)/1e6,
                   'rss_bytes': rss(pid)}
            report['warmups' if phase == 'warmup' else 'samples'].append(row)
            if index in (args.warmups, args.warmups+args.samples-1):
                gtk.capture_owned_client(session, 'palette', args.output / f'palette-{index:03d}')
            session.command('xdotool', 'key', '--clearmodifiers', 'Escape')
            wait_ready('palette closed through Escape', lambda: not any(row['name'] == title for row in probe({'name': title})))
            event('cycle_completed', **row)
        write(args.output / 'probes.json', probe_rows)
        report['open'] = quantiles([row['open_ms'] for row in report['samples']])
        report['query'] = quantiles([row['query_ms'] for row in report['samples']])
        memory = [row['rss_bytes'] for row in report['samples']]
        report['probe_cost'] = quantiles([(row['monotonic_ns']-row['started_ns'])/1e6 for row in probe_rows])
        if observer is not None:
            report['observer_scan_cost'] = quantiles([(row['response']['finished_ns']-row['response']['started_ns'])/1e6 for row in probe_rows])
        report['rss'] = {'first_bytes': memory[0], 'last_bytes': memory[-1], 'growth_bytes': memory[-1]-memory[0], 'peak_sample_bytes': max(memory)}
        report['passed'] = len(report['samples']) == args.samples
    except Exception as error:
        report['error'] = f'{type(error).__name__}: {error}'
        event('failed', error=report['error'])
        if session is not None and 'DISPLAY' in session.env:
            session.command('import', '-window', 'root', str(args.output / 'failed.png'), timeout=10, check=False)
    finally:
        write(args.output / 'probes.json', probe_rows)
        if observer is not None:
            observer.stdin.close()
            try:
                observer.wait(timeout=3)
            except subprocess.TimeoutExpired:
                observer.terminate()
                observer.wait(timeout=3)
            report['observer_exit'] = observer.returncode
            if observer.returncode:
                report['passed'], report['observer_error'] = False, 'Persistent observer did not exit successfully'
        if observer_log is not None:
            observer_log.close()
        if session is not None:
            try:
                session.close()
            except Exception as error:
                report['passed'], report['cleanup_error'] = False, str(error)
            for path in session.root.glob('*.log'):
                shutil.copyfile(path, args.output / path.name)
            for name in ('bus.conf', 'dbus-listener-override.json'):
                path = session.root / name
                if path.is_file():
                    shutil.copyfile(path, args.output / name)
        for path, expected in report.get('support_sha256', {}).items():
            if native.digest(path) != expected:
                report['passed'], report['support_error'] = False, 'Probe support source changed during observation'
        after = support.family.identity(args.repo, args.app)
        report['source_after'] = after
        if after != report.get('source_before'):
            report['passed'], report['source_error'] = False, 'GUI source changed during observation'
        trace.close()
        report['artifacts'] = [{'path': str(path.relative_to(args.output)), 'sha256': native.digest(path)}
                               for path in sorted(args.output.rglob('*')) if path.is_file()]
        write(args.output / 'palette-readiness.json', report)
        temporary.cleanup()
    print(json.dumps({'passed': report['passed'], 'report': str(args.output / 'palette-readiness.json'), 'error': report.get('error')}))
    return int(not report['passed'])

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--app', choices=('anvil', 'forge'), default='forge')
    for name in ('repo', 'binary', 'build-receipt', 'coordinator-source', 'daemon', 'wm', 'output'):
        parser.add_argument('--'+name, type=Path, required=True)
    parser.add_argument('--samples', type=int, default=30)
    parser.add_argument('--warmups', type=int, default=3)
    parser.add_argument('--observer', choices=('persistent', 'subprocess'), default='persistent')
    parser.add_argument('--poll-interval', type=float, default=.01)
    args = parser.parse_args()
    native.require(args.samples > 0 and args.warmups >= 0, 'Invalid sample count')
    native.require(0 < args.poll_interval <= 1, 'Invalid observation poll interval')
    for key,value in vars(args).items():
        if isinstance(value, Path): setattr(args,key,value.absolute() if key=='output' else value.resolve(strict=True))
    native.require(not args.output.exists(), 'Output must be a fresh directory')
    return run(args)

if __name__ == '__main__':
    raise SystemExit(main())
