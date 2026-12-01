#!/usr/bin/env python3
"""Observe actual production GTK shaping/painting with an opt-in ABI shim."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import select
import signal
import shutil
import struct
import subprocess
import sys
import termios
import time
import tty


DIRECTORY = Path(__file__).resolve().parent
GTK = runpy.run_path(str(DIRECTORY / 'gtk-resource-experiment.py'))
BASELINE = GTK['BASELINE']
MAGIC = 0x4A5445524D453037
METRICS = ['harfbuzz_shape', 'diagnostic_font_metadata', 'cairo_glyph_paint', 'cairo_text_glyph_paint',
           'pango_cairo_layout', 'font_map_load', 'fontset_map_load', 'gsk_render_entry']
FIELDS = ['calls', 'wall_ns', 'thread_cpu_ns', 'max_wall_ns', 'glyphs']
CORPORA = {
    'ascii_code': ('fn x() { a + 1 } ', 17),
    'chinese': ('中文 ', 5),
    'combining': ('e\u0301 a\u0308 ', 4),
    'emoji_variants': ('♥\ufe0e ♥\ufe0f ', 5),
    'zwj': ('👩\u200d💻 👍🏽 ', 6),
    'flags': ('🇨🇳 🇫🇷 ', 6),
    'mixed_styles': ('public 中文 e\u0301 ', 14),
}


def counters(path, pid=None):
    data = path.read_bytes()
    if len(data) != 640:
        raise ValueError('renderer counter file has an unsupported size')
    words = struct.unpack('<80Q', data)
    if words[:3] != (MAGIC, 3, 80) or (pid is not None and words[3] != pid):
        raise ValueError('renderer counter ABI or process identity differs')
    return dict(pid=words[3], finalized=bool(words[4]), family_overflow=words[5],
                metrics={name:dict(zip(FIELDS, words[8 + index * 5:13 + index * 5]))
                         for index, name in enumerate(METRICS)},
                selected_font_family_hashes={f'{words[index]:016x}':words[index + 1]
                                             for index in range(48, 80, 2) if words[index]})


def difference(before, after):
    result = {}
    for name in METRICS:
        result[name] = {}
        for field in ['calls', 'wall_ns', 'thread_cpu_ns', 'glyphs']:
            value = after['metrics'][name][field] - before['metrics'][name][field]
            if value < 0:
                raise ValueError('renderer counter moved backwards')
            result[name][field] = value
    return dict(metrics=result,
                selected_font_family_hashes={key: value - before['selected_font_family_hashes'].get(key, 0)
                                            for key, value in after['selected_font_family_hashes'].items()
                                            if value > before['selected_font_family_hashes'].get(key, 0)})


def font_configuration(text, font):
    updated, count = re.subn(r'(?m)^font\s*=.*$', 'font = ' + json.dumps(font), text)
    if count != 1:
        raise ValueError('owned configuration does not contain one explicit font setting')
    return updated


def optional_memory(pid, identity):
    """Renderer counters stay independent from a non-atomic process census."""
    if BASELINE['process_identity'](pid) != identity:
        raise ValueError('production process identity changed')
    try:
        return dict(status='measured', **GTK['process_sample'](pid, identity))
    except (OSError, RuntimeError, ValueError) as error:
        if BASELINE['process_identity'](pid) != identity:
            raise ValueError('production process identity changed') from error
        return dict(status='unavailable', scope='identity-checked descendant RSS/PSS census',
                    reason=f'{type(error).__name__}: {error}')


def frame(corpus, ink, grid):
    index = list(CORPORA).index(corpus)
    red, green, blue = GTK['COLORS'][index % len(GTK['COLORS'])]
    unit, columns = CORPORA[corpus]
    repeats = max(1, min(80, grid[0] - 2) // columns)
    text = unit * repeats
    color = (228, 238, 248) if ink == 0 else (233, 173, 41)
    output = ('\x1b[?25l\x1b[2 q\x1b[2J\x1b[H'
              + ''.join(f'\x1b[{row};4H\x1b[48;2;{red};{green};{blue}m' + ' ' * 18
                        for row in range(3, 8)) + '\x1b[0m\x1b[9;1HE07 renderer fixture')
    for row in range(10, min(grid[1] - 1, 29)):
        output += f'\x1b[{row};1H\x1b[38;2;{color[0]};{color[1]};{color[2]}m'
        output += ('\x1b[1m' + text + '\x1b[0m') if corpus == 'mixed_styles' else text
    return (output + '\x1b[0m').encode()


def exchange(payload):
    if select.select([0], [], [], 0)[0]:
        raise ValueError('unexpected pending renderer witness input')
    pending = memoryview(payload + b'\x1b[6n')
    reply = bytearray()
    deadline = time.monotonic() + 15
    while pending or not BASELINE['REPLY'].fullmatch(reply):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError('public renderer fixture DSR barrier timed out')
        read, write, _ = select.select([0], [1] if pending else [], [], remaining)
        if read and pending:
            raise ValueError('input arrived before the complete renderer query write')
        if write:
            try:
                count = os.write(1, pending)
                if count <= 0:
                    raise RuntimeError('renderer witness write made no progress')
                pending = pending[count:]
            except BlockingIOError:
                pass
        if read:
            try:
                data = os.read(0, 64)
                if not data:
                    raise RuntimeError('PTY closed before renderer DSR response')
                reply.extend(data)
            except BlockingIOError:
                continue
            if len(reply) > 64:
                raise ValueError('unexpected renderer witness input')
    return bytes(reply)


def witness(directory):
    attributes = termios.tcgetattr(0)
    blocking = os.get_blocking(0)
    tty.setraw(0)
    os.set_blocking(0, False)
    generation, accepted = -1, 0
    try:
        initial = b'\x1b[?25l\x1b[2 q\x1b[2J\x1b[HE07 renderer fixture'
        exchange(initial)
        accepted += len(initial) + 4
        GTK['save'](directory / 'witness.json', dict(pid=os.getpid(), identity=BASELINE['proc_record'](os.getpid()),
                                                   clock_identity=GTK['PIXEL']['clock_identity']()))
        deadline = time.monotonic() + 600
        while time.monotonic() < deadline:
            GTK['save'](directory / 'grid.json', list(os.get_terminal_size(0)))
            path = directory / 'control.json'
            request = json.loads(path.read_text()) if path.exists() else None
            if request and request['generation'] > generation:
                generation = request['generation']
                if request['mode'] == 'quit':
                    GTK['save'](directory / 'witness-done.json', dict(status='passed', accepted_output_bytes=accepted))
                    return
                grid = list(os.get_terminal_size(0))
                payload = frame(request['corpus'], request['ink'], grid)
                response = exchange(payload)
                accepted += len(payload) + 4
                GTK['save'](directory / 'ack.json', dict(generation=generation, corpus=request['corpus'],
                    ink=request['ink'], grid=grid, bytes=len(payload), payload_sha256=hashlib.sha256(payload).hexdigest(),
                    dsr_reply_hex=response.hex(), accepted_output_bytes=accepted))
            time.sleep(.01)
        raise TimeoutError('renderer witness reached its bounded lifetime')
    finally:
        os.set_blocking(0, blocking)
        termios.tcsetattr(0, termios.TCSANOW, attributes)


def settled(path, pid):
    previous = counters(path, pid)
    quiet = 0
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        time.sleep(.05)
        current = counters(path, pid)
        if all(current['metrics'][name]['calls'] == previous['metrics'][name]['calls'] for name in METRICS):
            quiet += 1
        else:
            quiet = 0
        previous = current
        if quiet >= 4:
            return current
    return previous


def repaint(observer):
    clear = GTK['bind'](observer.library, 'XClearArea', GTK['c_int'], GTK['c_void_p'],
                        GTK['c_ulong'], GTK['c_int'], GTK['c_int'], GTK['c_int'], GTK['c_int'], GTK['c_int'])
    clear(observer.display, observer.window, 0, 0, 0, 0, 1)
    observer.sync(observer.display, 0)


def measure(args):
    build = json.loads(args.build_receipt.read_text())
    args.app = build['project']
    args.binary = Path(build['binaries'][args.app]['path'])
    args.binary_sha256 = build['binaries'][args.app]['sha256']
    args.source_revision, args.core_revision = build['source_revision'], build['core_revision']
    GTK['validate_build_record'](build, args)
    if GTK['digest'](args.binary) != args.binary_sha256:
        raise ValueError('production executable digest differs before E07')
    environment, _ = GTK['prepare'](args)
    font_family, point_size = args.font.rsplit(' ', 1)
    initial_point_size = float(point_size)
    font_artifacts = []
    if args.font_file:
        font_directory = Path(environment['XDG_DATA_HOME']) / 'fonts'
        font_directory.mkdir()
        for index, font_file in enumerate(args.font_file):
            destination = font_directory / f'{index}-{font_file.name}'
            shutil.copy2(font_file, destination)
            font_artifacts.append(dict(source=str(font_file), path=str(destination),
                                       sha256=GTK['digest'](destination), bytes=destination.stat().st_size))
    counter_file = args.output / 'renderer-counters.bin'
    environment.update(LD_PRELOAD=str(args.shim), JTERM_E07_COUNTERS=str(counter_file),
                       JTERM_E07_EXECUTABLE=args.binary.name)
    command = [str(args.binary), '--config', str(args.output / 'configuration.toml'), '--mode', 'block',
               '--no-restore', '--execute', sys.executable, str(Path(__file__).resolve()), 'witness', str(args.output)]
    report = dict(schema='jterm-production-renderer-e07/1', status='running', app=args.app,
        source_revision=args.source_revision, core_revision=args.core_revision, binary_sha256=args.binary_sha256,
        production_receipt_sha256=GTK['digest'](args.build_receipt), shim_sha256=GTK['digest'](args.shim),
        harness_sha256=GTK['digest'](Path(__file__)), command=command,
        scope='opt-in ABI-instrumented exact production GTK executable and actual software Cairo draw path',
        default_profile='shim absent; no additional production hot-path work',
        counter_scope='whole-app interposed production calls plus separately labeled diagnostic font metadata; deltas retain chrome/background scope',
        timing_scope='per-call process monotonic wall duration and same-thread CPU duration; nested stages are not additive',
        cache_scope='observed shaping work avoidance and glyph repaint; private Pango hit/miss counters unavailable',
        font_metadata_scope='family hashes from FreeType faces selected by interposed Cairo glyph painting; process-wide and bounded',
        memory_scope='optional identity-checked descendant RSS/PSS; unstable samples are unavailable, never smaller-scope substitutes',
        font_artifacts=font_artifacts,
        dpi_scope='native DPI unchanged; separate existing Ember CPU-only scale trials retain their own scope',
        unavailable=['GPU submission', 'physical presentation', 'private Pango cache hit/miss and allocation ledger'],
        phases=[])
    path = args.output / 'report.json'
    GTK['save'](path, report)
    process, observer, ready = None, None, None
    generation = 0
    try:
        report['font_config_matches'] = {}
        for name, request in [('primary', font_family), ('cjk', font_family + ':charset=4e2d')]:
            result = subprocess.check_output(['fc-match', '-f', '%{family}\n%{file}\n%{index}\n', request],
                                             env=environment, text=True).splitlines()
            report['font_config_matches'][name] = dict(request=request, family=result[0], path=result[1],
                                                       face_index=result[2], sha256=GTK['digest'](Path(result[1])))
        if font_artifacts and report['font_config_matches']['primary']['sha256'] != font_artifacts[0]['sha256']:
            raise ValueError('primary font request did not resolve to the supplied font artifact')
        report['controlled_primary_font'] = bool(font_artifacts)
        GTK['save'](path, report)
        with (args.output / 'application.log').open('x') as log:
            process = subprocess.Popen(command, env=environment, cwd=Path(environment['HOME']) / 'workspace',
                                       stdout=log, stderr=log, start_new_session=True)
            identity = BASELINE['process_identity'](process.pid)
            if identity['executable_sha256'] != args.binary_sha256:
                raise ValueError('running production executable differs')
            report['host'] = identity
            window = int(GTK['NATIVE']['native_window'](process.pid, time.monotonic() + 30), 0)
            report['window'] = window
            GTK['NATIVE']['calibrate'](str(window), args.output / 'grid.json', time.monotonic() + 30, False)
            ready = GTK['NATIVE']['wait_json'](args.output / 'witness.json', time.monotonic() + 10)
            observer = GTK['WindowObserver'](window)
            report['baseline'] = settled(counter_file, process.pid)
            time.sleep(.5)
            idle = settled(counter_file, process.pid)
            report['idle_background_delta'] = difference(report['baseline'], idle)
            for index, corpus in enumerate(CORPORA):
                for operation, ink in [('first_corpus_visit', 0), ('same_text', 0), ('forced_repaint', 0), ('ink_only', 1)]:
                    before = counters(counter_file, process.pid)
                    observer.activity()
                    generation += 1
                    GTK['save'](args.output / 'control.json', dict(generation=generation, mode='text', corpus=corpus, ink=ink))
                    acknowledgment = GTK['wait_ack'](args.output, generation, 15)
                    if operation in ('first_corpus_visit', 'forced_repaint'):
                        if operation == 'forced_repaint':
                            repaint(observer)
                        GTK['verify_color'](window, index, 15)
                    after = settled(counter_file, process.pid)
                    damage = observer.activity()
                    report['phases'].append(dict(corpus=corpus, operation=operation, ack=acknowledgment,
                        before=before, after=after, delta=difference(before, after),
                        window_damage=damage, private_root_damage=observer.last_root_activity,
                        process=optional_memory(process.pid, identity)))
                    GTK['save'](path, report)
            for point_size in [initial_point_size + 2, initial_point_size]:
                before = counters(counter_file, process.pid)
                geometry_before = json.loads((args.output / 'grid.json').read_text())
                configuration = args.output / 'configuration.toml'
                temporary = configuration.with_suffix('.toml.next')
                temporary.write_text(font_configuration(configuration.read_text(), f'{font_family} {point_size:g}'))
                temporary.replace(configuration)
                deadline = time.monotonic() + 5
                while time.monotonic() < deadline:
                    if json.loads((args.output / 'grid.json').read_text()) != geometry_before:
                        break
                    time.sleep(.05)
                generation += 1
                GTK['save'](args.output / 'control.json', dict(generation=generation, mode='text',
                                                            corpus='mixed_styles', ink=1))
                acknowledgment = GTK['wait_ack'](args.output, generation, 15)
                GTK['verify_color'](window, list(CORPORA).index('mixed_styles'), 15)
                after = settled(counter_file, process.pid)
                report['phases'].append(dict(corpus='mixed_styles', operation='font_configuration_change',
                    requested_font=f'{font_family} {point_size:g}', geometry_before=geometry_before,
                    geometry_after=acknowledgment['grid'], geometry_changed=acknowledgment['grid'] != geometry_before,
                    ack=acknowledgment,
                    before=before, after=after, delta=difference(before, after),
                    process=optional_memory(process.pid, identity)))
                GTK['save'](path, report)
            report['positive_shape'] = any(item['delta']['metrics']['harfbuzz_shape']['calls'] > 0 for item in report['phases'])
            report['positive_glyph_paint'] = any(item['delta']['metrics']['cairo_glyph_paint']['calls'] > 0 for item in report['phases'])
            report['font_geometry_effects_observed'] = all(item['geometry_changed'] for item in report['phases']
                                                          if item['operation'] == 'font_configuration_change')
            if not report['positive_shape'] or not report['positive_glyph_paint']:
                raise ValueError('interposed production shape/paint positive control missing')
            generation += 1
            GTK['save'](args.output / 'control.json', dict(generation=generation, mode='quit'))
            deadline = time.monotonic() + 15
            while not (args.output / 'witness-done.json').exists() and time.monotonic() < deadline:
                time.sleep(.02)
            if not (args.output / 'witness-done.json').exists():
                raise TimeoutError('controlled renderer fixture did not exit')
            time.sleep(.2)
            if process.poll() is None:
                observer.request_close()
            report['exit_code'] = process.wait(timeout=15)
            report['final_counters'] = counters(counter_file, process.pid)
            report['counter_entry_status'] = {name: 'observed' if value['calls'] else 'entry_not_observed'
                                               for name, value in report['final_counters']['metrics'].items()}
            report['font_metadata_status'] = 'observed' if report['final_counters']['selected_font_family_hashes'] else 'unavailable'
            report['optional_memory_samples'] = {status:sum(item['process']['status'] == status for item in report['phases'])
                                                  for status in ['measured', 'unavailable']}
            if report['exit_code'] != 0 or not report['final_counters']['finalized']:
                raise ValueError('production diagnostic process did not finalize normally')
            if GTK['digest'](args.binary) != args.binary_sha256:
                raise ValueError('production executable changed during E07')
            report['status'] = 'passed'
    except (Exception, KeyboardInterrupt) as error:
        report.update(status='failed', error=f'{type(error).__name__}: {error}')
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
            report['forced_cleanup'] = True
        GTK['save'](path, report)
    return int(report['status'] != 'passed')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest='mode', required=True)
    child = modes.add_parser('witness')
    child.add_argument('directory', type=Path)
    parent = modes.add_parser('measure')
    parent.add_argument('--build-receipt', type=Path, required=True)
    parent.add_argument('--shim', type=Path, required=True)
    parent.add_argument('--output', type=Path, required=True)
    parent.add_argument('--font', default='JetBrains Mono 12')
    parent.add_argument('--font-file', action='append', default=[], type=Path,
                        help='first artifact is the requested primary; later artifacts are scoped fallbacks')
    args = parser.parse_args()
    if args.mode == 'witness':
        witness(args.directory)
        return 0
    args.output, args.shim = args.output.resolve(), args.shim.resolve()
    return measure(args)


if __name__ == '__main__':
    sys.exit(main())
