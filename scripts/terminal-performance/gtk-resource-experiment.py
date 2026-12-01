#!/usr/bin/env python3
"""Prepare or measure one isolated GTK frontend's E08 window/resource phases."""

import argparse
from ctypes import CDLL, POINTER, Structure, Union, byref, c_char, c_char_p, c_int, c_long, c_short, c_ulong, c_ushort, c_void_p
from ctypes.util import find_library
import hashlib
from io import BytesIO
import json
import os
from pathlib import Path
import platform
import re
import runpy
import select
import signal
import subprocess
import sys
import termios
import time
import tty


DIRECTORY = Path(__file__).resolve().parent
BASELINE = runpy.run_path(str(DIRECTORY / 'terminal-baseline.py'))
NATIVE = runpy.run_path(str(DIRECTORY / 'gtk-native-experiments.py'))
PIXEL = runpy.run_path(str(DIRECTORY / 'terminal-key-to-pixel.py'))
COLORS = [(17, 223, 87), (229, 39, 137), (47, 119, 233), (231, 177, 23), (151, 67, 219)]
PUBLIC = ('public-gtk-resource 0123456789 中文 e\u0301 👩\u200d💻\r\n' * 64).encode()


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def save(path, value):
    temporary = path.with_suffix(path.suffix + '.next')
    temporary.write_text(json.dumps(value, indent=2) + '\n')
    temporary.replace(path)


def marker(generation):
    red, green, blue = COLORS[generation % len(COLORS)]
    return ('\x1b[?25l\x1b[2 q\x1b[2J\x1b[H'
            + ''.join(f'\x1b[{row};4H\x1b[48;2;{red};{green};{blue}m' + ' ' * 18
                      for row in range(3, 8))
            + f'\x1b[0m\x1b[10;1HE08-GTK generation {generation}\r\n').encode()


def witness(directory):
    """A public fixture with no keyboard echo or real user terminal contents."""
    blocking = os.get_blocking(1)
    settings = termios.tcgetattr(0)
    tty.setraw(0)
    os.set_blocking(1, False)
    pending = memoryview(marker(0))
    mode, generation, written = 'idle', 0, 0
    acknowledged = -1
    deadline = time.monotonic() + 7200
    try:
        save(directory / 'witness.json', dict(pid=os.getpid(),
             identity=BASELINE['proc_record'](os.getpid()), clock_identity=PIXEL['clock_identity']()))
        geometry = None
        while time.monotonic() < deadline:
            grid = list(os.get_terminal_size(0))
            if grid != geometry:
                save(directory / 'grid.json', grid)
                geometry = grid
            if not pending:
                if acknowledged != generation:
                    save(directory / 'ack.json', dict(generation=generation, mode=mode,
                                                      accepted_output_bytes=written))
                    acknowledged = generation
                if mode == 'quit':
                    save(directory / 'witness-done.json', dict(generation=generation,
                         accepted_output_bytes=written, status='passed'))
                    return
                path = directory / 'control.json'
                control = json.loads(path.read_text()) if path.exists() else None
                if control and control['generation'] > generation:
                    generation, mode = control['generation'], control['mode']
                    if mode not in ('idle', 'flood', 'quit'):
                        raise ValueError('unknown resource fixture command')
                    pending = memoryview(b'\r\nE08-GTK-EXIT\r\n' if mode == 'quit' else marker(generation))
                elif mode == 'flood':
                    pending = memoryview(PUBLIC)
                else:
                    time.sleep(.01)
                    continue
            if select.select([], [1], [], .05)[1]:
                try:
                    count = os.write(1, pending)
                except BlockingIOError:
                    continue
                if count <= 0:
                    raise RuntimeError('fixture output made no progress')
                written += count
                pending = pending[count:]
        raise TimeoutError('resource fixture reached its bounded lifetime')
    finally:
        os.set_blocking(1, blocking)
        termios.tcsetattr(0, termios.TCSANOW, settings)


def parse_rollup(text):
    values = {}
    for line in text.splitlines():
        if (match := re.fullmatch(r'(Rss|Pss):\s+(\d+) kB', line)):
            values[match[1].lower() + '_bytes'] = int(match[2]) * 1024
    if set(values) != {'rss_bytes', 'pss_bytes'}:
        raise ValueError('complete RSS/PSS rollup unavailable')
    return values


def process_sample(pid, identity):
    if BASELINE['process_identity'](pid) != identity:
        raise ValueError('desktop process identity changed')
    before = BASELINE['process_tree_rss'](pid, identity)
    records = []
    for item in before['processes']:
        child = item['pid']
        expected = (item['parent_pid'], item['start_ticks'])
        if BASELINE['proc_record'](child) != expected:
            raise ValueError('descendant identity changed before PSS sample')
        values = parse_rollup(Path(f'/proc/{child}/smaps_rollup').read_text())
        if BASELINE['proc_record'](child) != expected:
            raise ValueError('descendant identity changed during PSS sample')
        records.append(dict(pid=child, parent_pid=expected[0], start_ticks=expected[1], **values))
    after = BASELINE['process_tree_rss'](pid, identity)
    keys = lambda value: {(row['pid'], row['parent_pid'], row['start_ticks']) for row in value['processes']}
    if keys(before) != keys(after):
        raise ValueError('descendant census changed during memory sampling')
    host = next(row for row in records if row['pid'] == pid)
    return dict(host=host, descendants_including_host=records,
                summed_rss_bytes=sum(row['rss_bytes'] for row in records),
                summed_pss_bytes=sum(row['pss_bytes'] for row in records),
                host_threads=len(list(Path(f'/proc/{pid}/task').iterdir())),
                host_fds=len(list(Path(f'/proc/{pid}/fd').iterdir())))


def bind(library, name, result, *arguments):
    function = getattr(library, name)
    function.restype, function.argtypes = result, arguments
    return function


class ClientData(Union):
    _fields_ = [('bytes', c_char * 20), ('longs', c_long * 5)]


class ClientMessage(Structure):
    _fields_ = [('type', c_int), ('serial', c_ulong), ('send_event', c_int),
                ('display', c_void_p), ('window', c_ulong), ('message_type', c_ulong),
                ('format', c_int), ('data', ClientData)]


class Rectangle(Structure):
    _fields_ = [('x', c_short), ('y', c_short), ('width', c_ushort), ('height', c_ushort)]


class DamageEvent(Structure):
    _fields_ = [('type', c_int), ('serial', c_ulong), ('send_event', c_int),
                ('display', c_void_p), ('drawable', c_ulong), ('damage_id', c_ulong),
                ('level', c_int), ('more', c_int), ('timestamp', c_ulong),
                ('area', Rectangle), ('geometry', Rectangle)]


class Event(Union):
    _fields_ = [('type', c_int), ('client', ClientMessage), ('damage', DamageEvent), ('padding', c_long * 24)]


class WindowObserver:
    def __init__(self, window):
        self.library = CDLL(find_library('X11') or 'libX11.so.6')
        self.display = bind(self.library, 'XOpenDisplay', c_void_p, c_void_p)(None)
        if not self.display:
            raise RuntimeError('X11 display unavailable')
        self.window = window
        self.pending = bind(self.library, 'XPending', c_int, c_void_p)
        self.next_event = bind(self.library, 'XNextEvent', c_int, c_void_p, POINTER(Event))
        self.sync = bind(self.library, 'XSync', c_int, c_void_p, c_int)
        self.damage, self.root_damage, self.damage_status = None, None, 'unavailable'
        self.last_root_activity = None
        name = find_library('Xdamage')
        if name:
            extension = CDLL(name)
            event, error = c_int(), c_int()
            query = bind(extension, 'XDamageQueryExtension', c_int, c_void_p, POINTER(c_int), POINTER(c_int))
            if query(self.display, byref(event), byref(error)):
                create = bind(extension, 'XDamageCreate', c_ulong, c_void_p, c_ulong, c_int)
                root = bind(self.library, 'XDefaultRootWindow', c_ulong, c_void_p)(self.display)
                self.damage = create(self.display, window, 3)
                self.root_damage = create(self.display, root, 3)
                self.damage_event = event.value
                self.subtract = bind(extension, 'XDamageSubtract', None, c_void_p, c_ulong, c_ulong, c_ulong)
                self.damage_status = 'available'

    def activity(self):
        if self.damage is None:
            return None
        self.sync(self.display, 0)
        count, root_count = 0, 0
        event = Event()
        for _ in range(4096):
            if not self.pending(self.display):
                break
            self.next_event(self.display, byref(event))
            if event.type == self.damage_event:
                count += int(event.damage.damage_id == self.damage)
                root_count += int(event.damage.damage_id == self.root_damage)
        else:
            raise RuntimeError('X11 event census exceeded its bounded capacity')
        self.subtract(self.display, self.damage, 0, 0)
        self.subtract(self.display, self.root_damage, 0, 0)
        self.sync(self.display, 0)
        self.last_root_activity = root_count
        return count

    def request_close(self):
        atom = bind(self.library, 'XInternAtom', c_ulong, c_void_p, c_char_p, c_int)
        event = Event()
        event.client.type, event.client.send_event = 33, 1
        event.client.display, event.client.window = self.display, self.window
        event.client.message_type = atom(self.display, b'WM_PROTOCOLS', 0)
        event.client.format = 32
        event.client.data.longs[0] = atom(self.display, b'WM_DELETE_WINDOW', 0)
        sent = bind(self.library, 'XSendEvent', c_int, c_void_p, c_ulong, c_int, c_long, POINTER(Event))
        if not sent(self.display, self.window, 0, 0, byref(event)):
            raise RuntimeError('WM_DELETE_WINDOW request was refused')
        self.sync(self.display, 0)

    def close(self):
        # Closing our X11 client also releases its extension resources, including
        # when the application has already destroyed the observed drawable.
        bind(self.library, 'XCloseDisplay', c_int, c_void_p)(self.display)


def timing_records(path):
    return [json.loads(line.split('JTERM_GTK_TIMING ', 1)[1])
            for line in path.read_text().splitlines() if line.startswith('JTERM_GTK_TIMING ')]


def validate_build_record(record, args):
    expected = dict(status='passed', project=args.app, source_revision=args.source_revision,
                    core_revision=args.core_revision)
    if any(record.get(key) != value for key, value in expected.items()):
        raise ValueError('production build receipt differs from the requested source graph')
    if record['binaries'][args.app]['sha256'] != args.binary_sha256:
        raise ValueError('production build receipt differs from the requested executable')


def wait_ack(directory, generation, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        path = directory / 'ack.json'
        if path.exists() and (value := json.loads(path.read_text()))['generation'] == generation:
            return value
        time.sleep(.02)
    raise TimeoutError('controlled PTY fixture did not acknowledge its generation')


def verify_color(window, generation, timeout):
    from PIL import Image
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        image = subprocess.check_output(['import', '-window', str(window), 'png:-'], timeout=5)
        with Image.open(BytesIO(image)) as frame:
            pixels = frame.convert('RGB')
            if sum(value == COLORS[generation % len(COLORS)] for value in pixels.getdata()) >= 24:
                return
        time.sleep(.05)
    raise TimeoutError('latest controlled frame color did not recover after mapping')


def prepare(args):
    args.output.mkdir(parents=True, exist_ok=False)
    environment = os.environ.copy()
    fixture_home = args.output / 'home'
    fixture_home.mkdir(mode=0o700)
    (fixture_home / 'workspace').mkdir()
    environment['HOME'] = str(fixture_home)
    for name in ['XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME', 'XDG_STATE_HOME', 'XDG_RUNTIME_DIR']:
        directory = args.output / name.lower()
        directory.mkdir(mode=0o700)
        environment[name] = str(directory)
    settings = Path(environment['XDG_CONFIG_HOME']) / 'gtk-4.0'
    settings.mkdir()
    (settings / 'settings.ini').write_text('[Settings]\ngtk-cursor-blink=0\ngtk-enable-animations=0\n')
    environment.update(GDK_BACKEND='x11', GSK_RENDERER='cairo', LIBGL_ALWAYS_SOFTWARE='1',
                       JTERM_GTK_TIMING='1', ENV='/dev/null', BASH_ENV='/dev/null')
    configuration = args.output / 'configuration.toml'
    configuration.write_text('eva_companion_enabled = false\nshell = "/bin/bash"\nfont = ' + json.dumps(args.font) + '\n')
    command = [str(args.binary), '--config', str(configuration), '--mode', 'block', '--no-restore',
               '--execute', sys.executable, str(Path(__file__).resolve()), 'witness', str(args.output)]
    return environment, command


def measure(args):
    if digest(args.binary) != args.binary_sha256:
        raise ValueError('frontend binary differs from the supplied digest')
    environment, command = prepare(args)
    report = dict(schema='jterm-gtk-resource-experiment/1', status='prepared', app=args.app,
                  source_revision=args.source_revision, core_revision=args.core_revision,
                  binary_sha256=args.binary_sha256, command=command,
                  harness_sha256=digest(Path(__file__)),
                  native_helper_sha256=digest(DIRECTORY / 'gtk-native-experiments.py'),
                  memory_helper_sha256=digest(DIRECTORY / 'terminal-baseline.py'),
                  scope='one native X11 GTK window; software renderer and declared procfs process tree',
                  unavailable_scopes=['physical presentation', 'shape-cache allocation ledger', 'GPU allocation ledger'],
                  drawing_scope='separate owned-window and private-X11-root coalesced XDamage notifications; no frame/GPU/physical inference',
                  memory_scope='identity-checked non-atomic descendant RSS/PSS census; summed RSS can count shared pages repeatedly',
                  clock_identity=PIXEL['clock_identity'](), phase_seconds=args.seconds,
                  environment=dict(kernel=platform.release(), machine=platform.machine(),
                                   display=os.environ.get('DISPLAY'), font=args.font,
                                   pid_namespace=os.readlink('/proc/self/ns/pid'),
                                   observer_cpu_affinity=sorted(os.sched_getaffinity(0))),
                  source_provenance=dict(source_revisions='operator_declared', running_binary='digest_checked'),
                  cursor_and_animations='VT cursor hidden; GTK cursor blink and animations disabled',
                  profile_scope='fresh app-child HOME, empty working directory, scoped XDG and explicit config; operator environment unchanged', phases=[])
    if args.build_receipt:
        validate_build_record(json.loads(args.build_receipt.read_text()), args)
        report['source_provenance'] = dict(source_revisions='matched successful production-build receipt',
                                          build_receipt_sha256=digest(args.build_receipt), running_binary='digest_checked')
    path = args.output / 'report.json'
    save(path, report)
    if args.prepare_only:
        return 0
    process, observer, ready = None, None, None
    generation = 0
    try:
        with (args.output / 'application.log').open('x') as log, (args.output / 'samples.jsonl').open('x') as samples:
            process = subprocess.Popen(command, env=environment, cwd=Path(environment['HOME']) / 'workspace',
                                       stdout=log, stderr=log, start_new_session=True)
            identity = BASELINE['process_identity'](process.pid)
            if identity['executable_sha256'] != args.binary_sha256:
                raise ValueError('running frontend executable differs from its recorded binary')
            report['host'] = identity
            report['status'] = 'running'
            save(path, report)
            window = int(NATIVE['native_window'](process.pid, time.monotonic() + 30), 0)
            report['window'] = window
            NATIVE['calibrate'](str(window), args.output / 'grid.json', time.monotonic() + 30, False)
            ready = NATIVE['wait_json'](args.output / 'witness.json', time.monotonic() + 10)
            report['witness'] = ready
            if ready['clock_identity'] != report['clock_identity']:
                raise ValueError('fixture and observer do not share the declared clock identity')
            NATIVE['ancestry'](ready['pid'], process.pid)
            observer = WindowObserver(window)
            report['xdamage_status'] = observer.damage_status
            report['xdamage_positive_controls'] = [dict(kind='registration_initial_region',
                owned_window_notifications=observer.activity(),
                private_root_notifications=observer.last_root_activity)]
            save(path, report)
            for phase, mode, mapped in [('idle', 'idle', True), ('output', 'flood', True),
                                         ('hidden_output', 'flood', False), ('restored_idle', 'idle', True)]:
                if not mapped:
                    subprocess.run(['xdotool', 'windowunmap', '--sync', str(window)], check=True)
                generation += 1
                save(args.output / 'control.json', dict(generation=generation, mode=mode))
                wait_ack(args.output, generation, 15)
                if mapped:
                    subprocess.run(['xdotool', 'windowmap', '--sync', str(window)], check=True)
                if phase in ('idle', 'restored_idle'):
                    verify_color(window, generation, 15)
                if phase == 'restored_idle':
                    report['latest_frame_recovered'] = True
                time.sleep(args.settle)
                settled_damage = observer.activity()
                report['xdamage_positive_controls'].append(dict(kind='planned_application_transition',
                    generation=generation, phase=phase, color_verified=phase in ('idle', 'restored_idle'),
                    owned_window_notifications=settled_damage,
                    private_root_notifications=observer.last_root_activity))
                begin = time.monotonic_ns()
                count, damaged = 0, 0 if observer.damage is not None else None
                root_damaged = 0 if observer.damage is not None else None
                while time.monotonic_ns() - begin < args.seconds * 1e9:
                    if process.poll() is not None:
                        raise RuntimeError('frontend exited during its resource phase')
                    sampling_started = time.monotonic_ns()
                    snapshot = process_sample(process.pid, identity)
                    activity = observer.activity()
                    if damaged is not None:
                        damaged += activity
                        root_damaged += observer.last_root_activity
                    samples.write(json.dumps(dict(phase=phase, sample=count, observer_ns=time.monotonic_ns(),
                                                  observer_sampling_ns=time.monotonic_ns() - sampling_started,
                                                  xdamage_notifications=activity,
                                                  xdamage_private_root_notifications=observer.last_root_activity,
                                                  **snapshot)) + '\n')
                    samples.flush()
                    count += 1
                    time.sleep(min(1, max(0, args.seconds - (time.monotonic_ns() - begin) / 1e9)))
                report['phases'].append(dict(phase=phase, elapsed_ns=time.monotonic_ns() - begin,
                                             samples=count, xdamage_notifications=damaged,
                                             xdamage_private_root_notifications=root_damaged))
                save(path, report)
            generation += 1
            save(args.output / 'control.json', dict(generation=generation, mode='quit'))
            wait_ack(args.output, generation, 15)
            deadline = time.monotonic() + 15
            while Path(f"/proc/{ready['pid']}").exists() and time.monotonic() < deadline:
                time.sleep(.02)
            if Path(f"/proc/{ready['pid']}").exists():
                raise TimeoutError('controlled PTY process did not exit before close')
            time.sleep(.2)
            if process.poll() is None:
                observer.request_close()
                report['graceful_close_method'] = 'WM_DELETE_WINDOW after controlled PTY exit'
            else:
                report['graceful_close_method'] = 'application auto-close after controlled PTY exit'
            code = process.wait(timeout=args.close_timeout)
            report['graceful_close_exit_code'] = code
            if code != 0:
                raise RuntimeError('frontend did not finish its graceful close successfully')
            if digest(args.binary) != args.binary_sha256:
                raise ValueError('frontend executable changed during measurement')
            report['gtk_timing'] = timing_records(args.output / 'application.log')
            report['gtk_timing_status'] = 'measured' if report['gtk_timing'] else 'unavailable'
            report['xdamage_control_status'] = {
                scope: 'positive_observed' if any((item.get(field) or 0) > 0
                      for item in report['xdamage_positive_controls'] if item.get('color_verified'))
                      else 'no_positive_application_observation'
                for scope, field in [('owned_window', 'owned_window_notifications'),
                                     ('private_display_root', 'private_root_notifications')]}
            report['status'] = 'passed'
    except (Exception, KeyboardInterrupt) as error:
        report.update(status='failed', error=f'{type(error).__name__}: {error}')
    finally:
        if observer is not None:
            observer.close()
        if ready and Path(f"/proc/{ready['pid']}").exists():
            save(args.output / 'control.json', dict(generation=generation + 1, mode='quit'))
            # A failed view must not leave its public generator running. A pidfd
            # keeps this exceptional cleanup bound to the recorded child birth.
            try:
                descriptor = os.pidfd_open(ready['pid'])
                try:
                    if BASELINE['proc_record'](ready['pid'])[1] == ready['identity'][1]:
                        signal.pidfd_send_signal(descriptor, signal.SIGTERM)
                        report['forced_fixture_cleanup'] = True
                    else:
                        report['fixture_pid_reused_after_exit'] = True
                finally:
                    os.close(descriptor)
            except (ProcessLookupError, FileNotFoundError):
                pass
            except (OSError, AttributeError) as error:
                report.update(status='failed', fixture_cleanup_error=str(error))
        if process is not None and process.poll() is None:
            report['forced_cleanup'] = True
            os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
        save(path, report)
    return int(report['status'] != 'passed')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest='mode', required=True)
    child = modes.add_parser('witness')
    child.add_argument('directory', type=Path)
    probe = modes.add_parser('measure')
    probe.add_argument('--app', choices=['anvil', 'forge'], required=True)
    probe.add_argument('--binary', type=Path, required=True)
    probe.add_argument('--binary-sha256', required=True)
    probe.add_argument('--source-revision', required=True)
    probe.add_argument('--core-revision', required=True)
    probe.add_argument('--output', type=Path, required=True)
    probe.add_argument('--seconds', type=float, default=60)
    probe.add_argument('--settle', type=float, default=3)
    probe.add_argument('--close-timeout', type=float, default=15)
    probe.add_argument('--font', default='JetBrains Mono 12')
    probe.add_argument('--build-receipt', type=Path)
    probe.add_argument('--prepare-only', action='store_true')
    args = parser.parse_args()
    if args.mode == 'witness':
        witness(args.directory)
        return 0
    if (not re.fullmatch('[0-9a-f]{64}', args.binary_sha256)
            or any(not re.fullmatch('[0-9a-f]{40}', value) for value in [args.source_revision, args.core_revision])):
        parser.error('supply full lowercase binary and source digests')
    if not 0 < args.seconds <= 3600 or not 0 <= args.settle <= 60 or not 0 < args.close_timeout <= 60:
        parser.error('invalid resource phase or close interval')
    args.binary, args.output = args.binary.resolve(), args.output.resolve()
    return measure(args)


if __name__ == '__main__':
    sys.exit(main())
