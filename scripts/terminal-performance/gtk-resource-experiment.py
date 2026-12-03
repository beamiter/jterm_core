#!/usr/bin/env python3
"""Prepare or measure one isolated native frontend's E08 window/resource phases."""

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
import statistics
import subprocess
import sys
import termios
import time
import tty


DIRECTORY = Path(__file__).resolve().parent
BASELINE = runpy.run_path(str(DIRECTORY / 'terminal-baseline.py'))
NATIVE = runpy.run_path(str(DIRECTORY / 'gtk-native-experiments.py'))
PIXEL = runpy.run_path(str(DIRECTORY / 'terminal-key-to-pixel.py'))
LAUNCH = runpy.run_path(str(DIRECTORY / 'native-resource-launch.py'))
PROCESS_SCOPE = runpy.run_path(str(DIRECTORY / 'native-resource-processes.py'))
GTK_APPS = ('anvil', 'forge')
PHASES = (
    ('idle', 'idle', True),
    ('output', 'flood', True),
    ('hidden_output', 'flood', False),
    ('restored_idle', 'idle', True),
)
COLORS = [(17, 223, 87), (229, 39, 137), (47, 119, 233), (231, 177, 23), (151, 67, 219)]
PUBLIC = ('public-gtk-resource 0123456789 中文 e\u0301 👩\u200d💻\r\n' * 64).encode()


def digest(path):
    value = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b''):
            value.update(chunk)
    return value.hexdigest()


def save(path, value):
    temporary = path.with_suffix(path.suffix + '.next')
    temporary.write_text(json.dumps(value, indent=2) + '\n')
    temporary.replace(path)


def write_artifact_manifest(directory, report):
    if report['status'] != 'passed':
        raise ValueError('only completed successful recordings can be sealed')
    names = ['report.json', 'samples.jsonl', 'witness.json', 'witness-done.json', 'ack.json']
    names.extend(control['color_evidence'] for control in report['xdamage_positive_controls']
                 if control.get('color_evidence') is not None)
    for name in names:
        if (not isinstance(name, str) or not name or name in ('.', '..')
                or Path(name).name != name or name == 'artifact-manifest.json'):
            raise ValueError('recording artifacts must use local filenames')
    files = {}
    for name in sorted(set(names)):
        artifact = directory / name
        if artifact.is_symlink() or not artifact.is_file():
            raise ValueError(f'recording artifact is missing or not a regular file: {name}')
        files[name] = digest(artifact)
    save(directory / 'artifact-manifest.json', dict(
        schema='jterm-native-resource-artifacts/1', files_sha256=files))


def marker(generation):
    red, green, blue = COLORS[generation % len(COLORS)]
    return ('\x1b[?25l\x1b[2 q\x1b[2J\x1b[H'
            + ''.join(f'\x1b[{row};4H\x1b[48;2;{red};{green};{blue}m' + ' ' * 18
                      for row in range(3, 8))
            + f'\x1b[0m\x1b[10;1HE08-GTK generation {generation}\r\n').encode()


def witness(directory, lifetime=7200):
    """A public fixture with no keyboard echo or real user terminal contents."""
    blocking = os.get_blocking(1)
    settings = termios.tcgetattr(0)
    tty.setraw(0)
    os.set_blocking(1, False)
    pending = memoryview(marker(0))
    mode, generation, written, payload_bytes = 'idle', 0, 0, 0
    pending_is_payload = False
    acknowledged = -1
    last_checkpoint = None
    next_checkpoint_poll = 0
    checkpoint_request = directory / 'checkpoint-request.json'
    deadline = time.monotonic() + lifetime
    try:
        save(directory / 'witness.json', dict(pid=os.getpid(),
             identity=BASELINE['proc_record'](os.getpid()), clock_identity=PIXEL['clock_identity']()))
        geometry = None
        while time.monotonic() < deadline:
            now = time.monotonic_ns()
            if now >= next_checkpoint_poll:
                next_checkpoint_poll = now + 25_000_000
                if checkpoint_request.exists():
                    request = json.loads(checkpoint_request.read_text())
                    if request['requested_ns'] != last_checkpoint and request['generation'] == generation:
                        last_checkpoint = request['requested_ns']
                        save(directory / 'checkpoint.json', dict(
                            requested_ns=last_checkpoint, observed_ns=time.monotonic_ns(),
                            generation=generation, mode=mode, accepted_output_bytes=written,
                            accepted_payload_bytes=payload_bytes,
                        ))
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
                    pending_is_payload = False
                elif mode == 'flood':
                    pending = memoryview(PUBLIC)
                    pending_is_payload = True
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
                if pending_is_payload:
                    payload_bytes += count
                pending = pending[count:]
        raise TimeoutError('resource fixture reached its bounded lifetime')
    finally:
        os.set_blocking(1, blocking)
        termios.tcsetattr(0, termios.TCSANOW, settings)


def parse_rollup(text):
    values = {}
    for line in text.splitlines():
        if (match := re.fullmatch(
                r'(Rss|Pss|Private_Clean|Private_Dirty|Pss_Anon|Pss_File|Pss_Shmem):\s+(\d+) kB', line)):
            values[match[1].lower() + '_bytes'] = int(match[2]) * 1024
    if not {'rss_bytes', 'pss_bytes'} <= values.keys():
        raise ValueError('complete RSS/PSS rollup unavailable')
    return values


def executable_signature(pid):
    executable = Path(f'/proc/{pid}/exe').stat()
    return (executable.st_dev, executable.st_ino, executable.st_size,
            executable.st_mtime_ns, executable.st_ctime_ns)


def executable_basename(pid):
    try:
        return Path(os.readlink(f'/proc/{pid}/exe')).name
    except (FileNotFoundError, PermissionError):
        return None


def process_sample(pid, identity, *, executable=None):
    if executable is None:
        unchanged = BASELINE['process_identity'](pid) == identity
    else:
        unchanged = (BASELINE['proc_record'](pid)[1] == identity['start_ticks']
                     and executable_signature(pid) == executable)
    if not unchanged:
        raise ValueError('desktop process identity changed')
    before = BASELINE['process_tree_rss'](pid, identity)
    records = []
    for item in before['processes']:
        child = item['pid']
        expected = (item['parent_pid'], item['start_ticks'])
        if BASELINE['proc_record'](child) != expected:
            raise ValueError('descendant identity changed before PSS sample')
        name = executable_basename(child)
        values = parse_rollup(Path(f'/proc/{child}/smaps_rollup').read_text())
        if BASELINE['proc_record'](child) != expected:
            raise ValueError('descendant identity changed during PSS sample')
        if executable_basename(child) != name:
            raise ValueError('descendant executable name changed during PSS sample')
        records.append(dict(pid=child, parent_pid=expected[0], start_ticks=expected[1],
                            executable_basename=name, **values))
    after = BASELINE['process_tree_rss'](pid, identity)
    keys = lambda value: {(row['pid'], row['parent_pid'], row['start_ticks']) for row in value['processes']}
    if keys(before) != keys(after):
        raise ValueError('descendant census changed during memory sampling')
    if executable is not None and executable_signature(pid) != executable:
        raise ValueError('desktop executable changed during memory sampling')
    host = next(row for row in records if row['pid'] == pid)
    return dict(host=host, descendants_including_host=records,
                summed_rss_bytes=sum(row['rss_bytes'] for row in records),
                summed_pss_bytes=sum(row['pss_bytes'] for row in records),
                host_threads=len(list(Path(f'/proc/{pid}/task').iterdir())),
                host_fds=len(list(Path(f'/proc/{pid}/fd').iterdir())))


def sample_scope(pid, identity, executable, helpers):
    children = PROCESS_SCOPE['owned_child_pids']()
    if pid not in children:
        raise ValueError('desktop process is no longer an owned measurement child')
    snapshot = process_sample(pid, identity, executable=executable)
    adopted = []
    for child in children:
        if child == pid:
            continue
        start_ticks = BASELINE['proc_record'](child)[1]
        if child not in helpers or helpers[child][0]['start_ticks'] != start_ticks:
            signature = executable_signature(child)
            helpers[child] = (BASELINE['process_identity'](child), signature)
        helper_identity, signature = helpers[child]
        adopted.append(process_sample(child, helper_identity, executable=signature))
    if PROCESS_SCOPE['owned_child_pids']() != children:
        raise RuntimeError('owned root census changed during memory sampling')
    for child in set(helpers).difference(children):
        del helpers[child]
    snapshot['adopted_process_trees'] = adopted
    for kind in ('rss', 'pss'):
        field = f'summed_{kind}_bytes'
        snapshot[f'owned_scope_{kind}_bytes'] = snapshot[field] + sum(row[field] for row in adopted)
    return snapshot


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


def checkpoint(directory, generation, timeout=10):
    requested_ns = time.monotonic_ns()
    save(directory / 'checkpoint-request.json', dict(generation=generation, requested_ns=requested_ns))
    path = directory / 'checkpoint.json'
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.exists() and (sample := json.loads(path.read_text()))['requested_ns'] == requested_ns:
            if (sample['generation'] != generation
                    or not requested_ns <= sample['observed_ns'] <= time.monotonic_ns()):
                raise ValueError('PTY checkpoint generation or monotonic clock differs')
            return sample
        time.sleep(.01)
    raise TimeoutError('controlled PTY fixture did not report its output counters')


def phase_payload(start, end, mode):
    if start['mode'] != mode or end['mode'] != mode:
        raise ValueError('PTY checkpoint mode differs from the measured phase')
    elapsed = end['observed_ns'] - start['observed_ns']
    output = end['accepted_output_bytes'] - start['accepted_output_bytes']
    payload = end['accepted_payload_bytes'] - start['accepted_payload_bytes']
    if elapsed <= 0 or not 0 <= payload <= output:
        raise ValueError('PTY progress counters did not advance monotonically')
    if (mode == 'flood') != (payload > 0):
        raise ValueError(f'PTY accepted an unexpected amount of public payload in {mode}')
    return dict(elapsed_ns=elapsed, accepted_pty_bytes=output, accepted_payload_bytes=payload)


def verify_color(window, generation, timeout, *, evidence=None):
    from PIL import Image
    deadline = time.monotonic() + timeout
    image = None
    while time.monotonic() < deadline:
        image = subprocess.check_output(['import', '-window', str(window), 'png:-'], timeout=5)
        with Image.open(BytesIO(image)) as frame:
            pixels = frame.convert('RGB')
            if sum(value == COLORS[generation % len(COLORS)] for value in pixels.getdata()) >= 24:
                if evidence is not None:
                    evidence.write_bytes(image)
                return
        time.sleep(.05)
    if evidence is not None and image is not None:
        evidence.with_name(f'{evidence.stem}-unmatched{evidence.suffix}').write_bytes(image)
    raise TimeoutError('latest controlled frame color did not recover after mapping')


def measure_phase(args, case, cycle, phase, mode, generation, samples, observer, sample_memory):
    start = checkpoint(args.output, generation)
    resources = {}
    count, damaged = 0, 0 if observer.damage is not None else None
    root_damaged = damaged
    seconds = args.seconds
    if cycle == args.cycles and phase == 'restored_idle' and args.final_idle_seconds is not None:
        seconds = args.final_idle_seconds
    duration = int(seconds * 1e9)
    while count == 0 or time.monotonic_ns() - start['observed_ns'] < duration:
        if case.poll() is not None:
            raise RuntimeError('frontend exited during its resource phase')
        sampling_started = time.monotonic_ns()
        snapshot = sample_memory()
        progress = checkpoint(args.output, generation)
        activity = observer.activity()
        if damaged is not None:
            damaged += activity
            root_damaged += observer.last_root_activity
        for field in ('owned_scope_rss_bytes', 'owned_scope_pss_bytes', 'host_threads', 'host_fds'):
            resources.setdefault(field, []).append(snapshot[field])
        samples.write(json.dumps(dict(
            cycle=cycle, phase=phase, sample=count, observer_ns=time.monotonic_ns(),
            observer_sampling_ns=time.monotonic_ns() - sampling_started,
            witness_progress=progress, xdamage_notifications=activity,
            xdamage_private_root_notifications=observer.last_root_activity, **snapshot,
        )) + '\n')
        samples.flush()
        count += 1
        time.sleep(min(1, max(0, (start['observed_ns'] + duration - time.monotonic_ns()) / 1e9)))
    end = checkpoint(args.output, generation)
    progress = phase_payload(start, end, mode)
    return dict(
        cycle=cycle, phase=phase, samples=count, **progress,
        witness_start=start, witness_end=end,
        accepted_payload_bytes_per_second=progress['accepted_payload_bytes'] * 1e9 / progress['elapsed_ns'],
        xdamage_notifications=damaged, xdamage_private_root_notifications=root_damaged,
        resources={field: dict(first=values[0], last=values[-1], peak=max(values),
                               median=statistics.median(values)) for field, values in resources.items()},
    )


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
                       GSETTINGS_BACKEND='memory', LC_ALL='C.UTF-8',
                       EVA_COMPANION_MODE='off', ENV='/dev/null', BASH_ENV='/dev/null')
    environment.pop('WAYLAND_DISPLAY', None)
    environment.pop('SWAYSOCK', None)
    final_extension = (args.final_idle_seconds or args.seconds) - args.seconds
    lifetime = int(args.cycles * len(PHASES) * (args.seconds + args.settle + 30) + final_extension + 120)
    witness = [sys.executable, str(Path(__file__).resolve()), 'witness', str(args.output),
               '--lifetime', str(lifetime)]
    if args.app in GTK_APPS:
        environment['JTERM_GTK_TIMING'] = '1'
        configuration = args.output / 'configuration.toml'
        configuration.write_text('eva_companion_enabled = false\nshell = "/bin/bash"\nfont = ' + json.dumps(args.font) + '\n')
        command = [str(args.binary), '--config', str(configuration), '--mode', 'block', '--no-restore',
                   '--execute', *witness]
    elif args.app == 'aether':
        command = [str(args.binary), '--working-directory', str(fixture_home / 'workspace'),
                   '--no-restore', '--execute', *witness]
    else:
        command = LAUNCH['prepare_winit'](args, environment, witness)
    return environment, command


def stop_measurement(signum, _frame):
    raise KeyboardInterrupt(f'received signal {signum}')


def measure(args):
    if digest(args.binary) != args.binary_sha256:
        raise ValueError('frontend binary differs from the supplied digest')
    environment, command = prepare(args)
    gtk = args.app in GTK_APPS
    report = dict(schema='jterm-gtk-resource-experiment/1' if gtk else 'jterm-native-resource-experiment/1',
                  status='prepared', app=args.app,
                  source_revision=args.source_revision, core_revision=args.core_revision,
                  binary_sha256=args.binary_sha256, command=command,
                  harness_sha256=digest(Path(__file__)),
                  native_helper_sha256=digest(DIRECTORY / 'gtk-native-experiments.py'),
                  memory_helper_sha256=digest(DIRECTORY / 'terminal-baseline.py'),
                  launch_helper_sha256=digest(DIRECTORY / 'native-resource-launch.py'),
                  process_helper_sha256=digest(DIRECTORY / 'native-resource-processes.py'),
                  scope='one native X11 window and its isolated benchmark process scope',
                  unavailable_scopes=['physical presentation', 'shape-cache allocation ledger', 'GPU allocation ledger'],
                  drawing_scope='separate owned-window and private-X11-root coalesced XDamage notifications; no frame/GPU/physical inference',
                  memory_scope='identity-checked descendant and separately adopted helper RSS/PSS; summed RSS can count shared pages repeatedly',
                  clock_identity=PIXEL['clock_identity'](), phase_seconds=args.seconds, cycles=args.cycles,
                  environment=dict(kernel=platform.release(), machine=platform.machine(),
                                   display=os.environ.get('DISPLAY'),
                                   font=args.font if args.app != 'aether' else None,
                                   font_scope='application defaults' if args.app == 'aether' else 'fixture configuration',
                                   pid_namespace=os.readlink('/proc/self/ns/pid'),
                                   observer_cpu_affinity=sorted(os.sched_getaffinity(0))),
                  source_provenance=dict(source_revisions='operator_declared', running_binary='digest_checked'),
                  cursor_and_animations=('VT cursor hidden; GTK cursor blink and animations disabled'
                                         if gtk else 'VT cursor hidden in the public PTY witness'),
                  profile_scope='fresh app-child HOME, empty working directory, scoped XDG and explicit config; operator environment unchanged', phases=[])
    if args.final_idle_seconds is not None:
        report['final_idle_seconds'] = args.final_idle_seconds
    if args.build_receipt:
        validate_build_record(json.loads(args.build_receipt.read_text()), args)
        report['source_provenance'] = dict(source_revisions='matched successful production-build receipt',
                                          build_receipt_sha256=digest(args.build_receipt), running_binary='digest_checked')
    path = args.output / 'report.json'
    save(path, report)
    if args.prepare_only:
        return 0
    process, observer, ready = None, None, None
    helpers = {}
    subreaper = False
    generation = 0
    previous_term = signal.signal(signal.SIGTERM, stop_measurement)
    try:
        with (args.output / 'application.log').open('x') as log, (args.output / 'samples.jsonl').open('x') as samples:
            subreaper = PROCESS_SCOPE['enable_subreaper']()
            report['owned_child_subreaper'] = subreaper
            process = subprocess.Popen(command, env=environment, cwd=Path(environment['HOME']) / 'workspace',
                                       stdout=log, stderr=log, start_new_session=True)
            executable = executable_signature(process.pid)
            identity = BASELINE['process_identity'](process.pid)
            if (identity['executable_sha256'] != args.binary_sha256
                    or executable_signature(process.pid) != executable):
                raise ValueError('running frontend executable differs from its recorded binary')
            report['host'] = identity
            report['status'] = 'running'
            save(path, report)
            window = int(NATIVE['native_window'](process.pid, time.monotonic() + 30), 0)
            report['window'] = window
            geometry, grid_calibration = NATIVE['calibrate'](
                str(window), args.output / 'grid.json', time.monotonic() + 30, False)
            report['grid_calibration'] = grid_calibration
            report['settled_window_geometry'] = geometry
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
            report['idle_recovery'] = []
            for cycle in range(1, args.cycles + 1):
                for phase, mode, mapped in PHASES:
                    report['current_phase'] = dict(cycle=cycle, phase=phase)
                    save(path, report)
                    if not mapped:
                        subprocess.run(['xdotool', 'windowunmap', '--sync', str(window)], check=True)
                    generation += 1
                    save(args.output / 'control.json', dict(generation=generation, mode=mode))
                    wait_ack(args.output, generation, 15)
                    if mapped:
                        subprocess.run(['xdotool', 'windowmap', '--sync', str(window)], check=True)
                    color_verified = mode == 'idle'
                    color_evidence = None
                    if color_verified:
                        color_evidence = f'cycle-{cycle:02d}-{phase}.png'
                        verify_color(window, generation, 15, evidence=args.output / color_evidence)
                    if phase == 'restored_idle':
                        report['latest_frame_recovered'] = True
                    time.sleep(args.settle)
                    settled_damage = observer.activity()
                    report['xdamage_positive_controls'].append(dict(kind='planned_application_transition',
                        cycle=cycle, generation=generation, phase=phase, color_verified=color_verified,
                        color_evidence=color_evidence,
                        owned_window_notifications=settled_damage,
                        private_root_notifications=observer.last_root_activity))
                    report['phases'].append(measure_phase(
                        args, process, cycle, phase, mode, generation, samples, observer,
                        lambda: sample_scope(process.pid, identity, executable, helpers)))
                    report.pop('current_phase')
                    save(path, report)
                idle, _, _, restored = report['phases'][-len(PHASES):]
                baseline = idle['resources']['owned_scope_pss_bytes']['median']
                recovered = restored['resources']['owned_scope_pss_bytes']['median']
                report['idle_recovery'].append(dict(
                    cycle=cycle, initial_median_pss_bytes=baseline,
                    restored_median_pss_bytes=recovered, delta_pss_bytes=recovered - baseline,
                    restored_observed_ns=restored['witness_end']['observed_ns'],
                ))
                save(path, report)
            if args.cycles > 1:
                first, last = report['idle_recovery'][0], report['idle_recovery'][-1]
                elapsed = last['restored_observed_ns'] - first['restored_observed_ns']
                delta = last['restored_median_pss_bytes'] - first['restored_median_pss_bytes']
                report['restored_idle_trend'] = dict(
                    elapsed_ns=elapsed, delta_pss_bytes=delta,
                    pss_bytes_per_minute=delta * 60e9 / elapsed,
                )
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
            report['owned_helpers_after_gui_exit'] = [
                PROCESS_SCOPE['child_identity'](pid) for pid in PROCESS_SCOPE['owned_child_pids']()
            ]
            if digest(args.binary) != args.binary_sha256:
                raise ValueError('frontend executable changed during measurement')
            report['gtk_timing'] = timing_records(args.output / 'application.log')
            report['gtk_timing_status'] = ('measured' if report['gtk_timing']
                                           else 'unavailable' if gtk else 'not_applicable')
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
            descriptor = os.pidfd_open(process.pid)
            try:
                try:
                    signal.pidfd_send_signal(descriptor, signal.SIGTERM)
                except ProcessLookupError:
                    pass
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    try:
                        signal.pidfd_send_signal(descriptor, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    process.wait()
            finally:
                os.close(descriptor)
        if subreaper:
            try:
                report['fixture_helper_teardown'] = PROCESS_SCOPE['reap_owned_helpers']()
                if report['fixture_helper_teardown']['remaining']:
                    report.update(status='failed', fixture_cleanup_error='owned helper still running')
            except (OSError, RuntimeError, TimeoutError) as error:
                report.update(status='failed', fixture_cleanup_error=str(error))
        try:
            save(path, report)
            if report['status'] == 'passed':
                try:
                    write_artifact_manifest(args.output, report)
                except (OSError, ValueError) as error:
                    report.update(status='failed', artifact_manifest_error=str(error))
                    save(path, report)
        finally:
            signal.signal(signal.SIGTERM, previous_term)
    return int(report['status'] != 'passed')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest='mode', required=True)
    child = modes.add_parser('witness')
    child.add_argument('directory', type=Path)
    child.add_argument('--lifetime', type=int, default=7200)
    probe = modes.add_parser('measure')
    probe.add_argument('--app', choices=(*GTK_APPS, 'aether', 'ember', 'frost'), required=True)
    probe.add_argument('--binary', type=Path, required=True)
    probe.add_argument('--binary-sha256', required=True)
    probe.add_argument('--source-revision', required=True)
    probe.add_argument('--core-revision', required=True)
    probe.add_argument('--output', type=Path, required=True)
    probe.add_argument('--seconds', type=float, default=60)
    probe.add_argument('--final-idle-seconds', type=float,
                       help='extend the last restored idle phase and keep sampling after output stops')
    probe.add_argument('--cycles', type=int, default=1)
    probe.add_argument('--settle', type=float, default=3)
    probe.add_argument('--close-timeout', type=float, default=15)
    probe.add_argument('--font', default='JetBrains Mono 12')
    probe.add_argument('--build-receipt', type=Path)
    probe.add_argument('--prepare-only', action='store_true')
    args = parser.parse_args()
    if args.mode == 'witness':
        if args.lifetime <= 0:
            parser.error('the witness lifetime must be positive')
        witness(args.directory, args.lifetime)
        return 0
    if (not re.fullmatch('[0-9a-f]{64}', args.binary_sha256)
            or any(not re.fullmatch('[0-9a-f]{40}', value) for value in [args.source_revision, args.core_revision])):
        parser.error('supply full lowercase binary and source digests')
    if (not 0 < args.seconds <= 3600 or not 1 <= args.cycles <= 100
            or (args.final_idle_seconds is not None and not args.seconds <= args.final_idle_seconds <= 3600)
            or not 0 <= args.settle <= 60 or not 0 < args.close_timeout <= 60):
        parser.error('invalid resource phase or close interval')
    args.binary, args.output = args.binary.resolve(), args.output.resolve()
    return measure(args)


if __name__ == '__main__':
    sys.exit(main())
