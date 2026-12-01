#!/usr/bin/env python3
"""Separate pure OSC4 color update control using the production E07 counter ABI."""

import argparse
import hashlib
from io import BytesIO
import json
import os
from pathlib import Path
import runpy
import shutil
import signal
import subprocess
import sys
import termios
import time
import tty


DIRECTORY = Path(__file__).resolve().parent
E07 = runpy.run_path(str(DIRECTORY / 'gtk-e07-renderer-experiment.py'))
GTK = E07['GTK']
BASELINE = E07['BASELINE']
COLORS = [(228, 238, 248), (233, 173, 41)]
PALETTE_INDEX = 200


def palette(ink):
    red, green, blue = COLORS[ink]
    return f'\x1b]4;{PALETTE_INDEX};#{red:02x}{green:02x}{blue:02x}\x07'.encode()


def reference(corpus, grid):
    true_color = b'\x1b[38;2;228;238;248m'
    content = E07['frame'](corpus, 0, grid).replace(true_color, f'\x1b[38;5;{PALETTE_INDEX}m'.encode())
    # A fixed background sentinel makes the palette change visible even for
    # color-emoji glyphs whose intrinsic colors ignore the text foreground.
    return palette(0) + content + f'\x1b[8;4H\x1b[48;5;{PALETTE_INDEX}m'.encode() + b' ' * 18 + b'\x1b[0m'


def witness(directory):
    attributes = termios.tcgetattr(0)
    blocking = os.get_blocking(0)
    tty.setraw(0)
    os.set_blocking(0, False)
    generation, accepted = -1, 0
    try:
        initial = b'\x1b[?25l\x1b[2 q\x1b[2J\x1b[HE07 palette fixture'
        E07['exchange'](initial)
        accepted += len(initial) + 4
        GTK['save'](directory / 'witness.json', dict(pid=os.getpid(), identity=BASELINE['proc_record'](os.getpid())))
        deadline = time.monotonic() + 600
        while time.monotonic() < deadline:
            grid = list(os.get_terminal_size(0))
            GTK['save'](directory / 'grid.json', grid)
            path = directory / 'control.json'
            request = json.loads(path.read_text()) if path.exists() else None
            if request and request['generation'] > generation:
                generation = request['generation']
                if request['mode'] == 'quit':
                    GTK['save'](directory / 'witness-done.json', dict(status='passed', accepted_output_bytes=accepted))
                    return
                pure = request['mode'] == 'palette'
                payload = palette(1) if pure else reference(request['corpus'], grid)
                reply = E07['exchange'](payload)
                accepted += len(payload) + 4
                GTK['save'](directory / 'ack.json', dict(generation=generation, mode=request['mode'],
                    corpus=request['corpus'], grid=grid, payload_bytes=len(payload),
                    payload_sha256=hashlib.sha256(payload).hexdigest(), palette_index=PALETTE_INDEX,
                    text_rewritten=not pure, dsr_reply_hex=reply.hex(), accepted_output_bytes=accepted))
            time.sleep(.01)
        raise TimeoutError('palette fixture reached its bounded lifetime')
    finally:
        os.set_blocking(0, blocking)
        termios.tcsetattr(0, termios.TCSANOW, attributes)


def image(window):
    from PIL import Image
    data = subprocess.check_output(['import', '-window', str(window), 'png:-'], timeout=5)
    with Image.open(BytesIO(data)) as value:
        return value.convert('RGB')


def mask(frame):
    return [(index % frame.width, index // frame.width)
            for index, color in enumerate(frame.getdata()) if color == COLORS[0]][:50000]


def visible_palette_change(window, positions, timeout=10):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        current = image(window)
        changed = sum(current.getpixel(position) == COLORS[1] for position in positions
                      if position[0] < current.width and position[1] < current.height)
        if changed >= 64:
            return changed
        time.sleep(.05)
    raise TimeoutError('pure palette metadata did not change the reference pixels')


def measure(args):
    build = json.loads(args.build_receipt.read_text())
    args.app, args.source_revision, args.core_revision = build['project'], build['source_revision'], build['core_revision']
    args.binary = Path(build['binaries'][args.app]['path'])
    args.binary_sha256 = build['binaries'][args.app]['sha256']
    GTK['validate_build_record'](build, args)
    if GTK['digest'](args.binary) != args.binary_sha256:
        raise ValueError('pure-palette executable digest differs')
    environment, _ = GTK['prepare'](args)
    fonts = Path(environment['XDG_DATA_HOME']) / 'fonts'
    fonts.mkdir()
    artifacts = []
    for index, path in enumerate(args.font_file):
        copied = fonts / f'{index}-{path.name}'
        shutil.copy2(path, copied)
        artifacts.append(dict(source=str(path), path=str(copied), sha256=GTK['digest'](copied)))
    counter_path = args.output / 'renderer-counters.bin'
    environment.update(LD_PRELOAD=str(args.shim), JTERM_E07_COUNTERS=str(counter_path), JTERM_E07_EXECUTABLE=args.binary.name)
    command = [str(args.binary), '--config', str(args.output / 'configuration.toml'), '--mode', 'block', '--no-restore',
               '--execute', sys.executable, str(Path(__file__).resolve()), 'witness', str(args.output)]
    record = dict(schema='jterm-production-e07-pure-palette/1', status='running', app=args.app,
        source_revision=args.source_revision, core_revision=args.core_revision, binary_sha256=args.binary_sha256,
        shim_sha256=GTK['digest'](args.shim), harness_sha256=GTK['digest'](Path(__file__)), font_artifacts=artifacts,
        scope='whole-app interposed shaping/painting around pure OSC4 palette metadata; no text rewrite in palette step',
        pixel_scope='known reference pixels change in software X11 readback; no frame/GPU/physical inference',
        cache_scope='actual work observed; no private cache-hit count or attribution of every call to terminal content', phases=[])
    path = args.output / 'report.json'
    GTK['save'](path, record)
    process, observer = None, None
    generation = 0
    try:
        resolved = subprocess.check_output(['fc-match', '-f', '%{file}', args.font.rsplit(' ', 1)[0]], env=environment, text=True)
        record['primary_font_sha256'] = GTK['digest'](Path(resolved))
        if artifacts and record['primary_font_sha256'] != artifacts[0]['sha256']:
            raise ValueError('pure-palette primary font request differs from controlled bytes')
        with (args.output / 'application.log').open('x') as log:
            process = subprocess.Popen(command, env=environment, cwd=Path(environment['HOME']) / 'workspace',
                                       stdout=log, stderr=log, start_new_session=True)
            identity = BASELINE['process_identity'](process.pid)
            if identity['executable_sha256'] != args.binary_sha256:
                raise ValueError('running pure-palette executable differs')
            record['host'] = identity
            window = int(GTK['NATIVE']['native_window'](process.pid, time.monotonic() + 30), 0)
            record['window'] = window
            GTK['NATIVE']['calibrate'](str(window), args.output / 'grid.json', time.monotonic() + 30, False)
            observer = GTK['WindowObserver'](window)
            for index, corpus in enumerate(E07['CORPORA']):
                for mode in ['reference', 'palette']:
                    if BASELINE['process_identity'](process.pid) != identity:
                        raise ValueError('pure-palette production process identity changed')
                    before = E07['counters'](counter_path, process.pid)
                    observer.activity()
                    generation += 1
                    GTK['save'](args.output / 'control.json', dict(generation=generation, mode=mode, corpus=corpus))
                    ack = GTK['wait_ack'](args.output, generation, 15)
                    if mode == 'reference':
                        GTK['verify_color'](window, index, 10)
                        positions = mask(image(window))
                        if len(positions) < 64:
                            raise ValueError('indexed-color reference sentinel unavailable')
                        changed = None
                    else:
                        changed = visible_palette_change(window, positions)
                        if ack['text_rewritten']:
                            raise ValueError('palette-only step rewrote text')
                    after = E07['settled'](counter_path, process.pid)
                    damage = observer.activity()
                    record['phases'].append(dict(corpus=corpus, operation=mode, ack=ack, before=before, after=after,
                        delta=E07['difference'](before, after), changed_reference_pixels=changed,
                        window_damage=damage, private_root_damage=observer.last_root_activity))
                    GTK['save'](path, record)
            generation += 1
            GTK['save'](args.output / 'control.json', dict(generation=generation, mode='quit'))
            deadline = time.monotonic() + 15
            while not (args.output / 'witness-done.json').exists() and time.monotonic() < deadline:
                time.sleep(.02)
            if not (args.output / 'witness-done.json').exists():
                raise TimeoutError('palette witness did not finish')
            time.sleep(.2)
            if process.poll() is None:
                observer.request_close()
            record['exit_code'] = process.wait(timeout=15)
            record['final_counters'] = E07['counters'](counter_path, process.pid)
            if record['exit_code'] or not record['final_counters']['finalized']:
                raise ValueError('pure-palette process did not finalize normally')
            if GTK['digest'](args.binary) != args.binary_sha256:
                raise ValueError('pure-palette executable changed during the observation')
            record['status'] = 'passed'
    except (Exception, KeyboardInterrupt) as error:
        record.update(status='failed', error=f'{type(error).__name__}: {error}')
    finally:
        if observer is not None:
            observer.close()
        if process is not None and process.poll() is None:
            GTK['save'](args.output / 'control.json', dict(generation=generation + 1, mode='quit'))
            os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            record['forced_cleanup'] = True
        GTK['save'](path, record)
    return int(record['status'] != 'passed')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest='mode', required=True)
    child = modes.add_parser('witness')
    child.add_argument('directory', type=Path)
    parent = modes.add_parser('measure')
    parent.add_argument('--build-receipt', type=Path, required=True)
    parent.add_argument('--shim', type=Path, required=True)
    parent.add_argument('--output', type=Path, required=True)
    parent.add_argument('--font', default='JetBrainsMono Nerd Font Mono 12')
    parent.add_argument('--font-file', action='append', default=[], type=Path)
    args = parser.parse_args()
    if args.mode == 'witness':
        witness(args.directory)
        return 0
    args.output, args.shim = args.output.resolve(), args.shim.resolve()
    return measure(args)


if __name__ == '__main__':
    sys.exit(main())
