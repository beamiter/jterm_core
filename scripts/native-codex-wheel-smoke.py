#!/usr/bin/env python3
"""Trace real fullscreen Codex wheel motion on a private Xvfb display.

Requires Pillow, NumPy, python-xlib, Xvfb, xdotool and ImageMagick.
Use a new --output directory. For example, from the sibling repositories:

    python3 jterm_core/scripts/native-codex-wheel-smoke.py --output /tmp/reading \
        anvil=anvil/target/release/anvil forge=forge/target/release/forge \
        frost=frost/target/release/frost ember=ember/target/release/ember \
        aether=aether/target/release/tauri-terminal-lab

The loopback Responses fixture uses a throwaway profile. The CLI itself must
be the foreground job. Do not insert a recording shell or a PTY proxy.
--allow-step is for comparison with older builds or disabled animation.
--cjk adds wide text and selects a fractional GTK font scale. Other renderers
use their own font settings. Aether opens a local shell tab after startup.
--sidebar checks scrolling both the transcript and an open source file,
including stationary pixels in the adjacent pane. Add --command-center to
open /agents alongside the two panes and check that its content stays fixed.
--rapid sends five notches 32 ms apart and reverses at 48 ms intervals.
--render-threads sets the Mesa software worker count for the test process.
Pixel timings include X server readback and Python work.
"""
import argparse
import ctypes
import importlib.util
import hashlib
import json
import os
from pathlib import Path
import random
import shlex
import shutil
import subprocess
import sys
import time

import numpy as np
from PIL import Image
from Xlib import X, display
from Xlib.ext import xtest

HERE = Path(__file__).resolve().parent


def helper():
    spec = importlib.util.spec_from_file_location('sidebar_smoke', HERE / 'native-codex-sidebar-smoke.py')
    module = importlib.util.module_from_spec(spec)
    sys.dont_write_bytecode = True
    spec.loader.exec_module(module)
    return module


def trace(desktop, label, buttons, smooth, side=None, command_center=False, rapid=False):
    """Track one unique text fragment in a fixed X11 window crop."""
    connection = display.Display(desktop.env['DISPLAY'])
    window = connection.create_resource_object('window', int(desktop.window))
    geometry = window.get_geometry()
    width, height = geometry.width, geometry.height
    x, crop_y = width * 2 // 5, height // 2 - 180
    crop_w, crop_h = min(280, width - x - 30), 360

    if side:
        x, fixed_x = (1200, 510) if side == 'file' else (510, 1200)
        if command_center:
            x, fixed_x = (2060, 900) if side == 'file' else (900, 2060)
        crop_w = 160

    def neighbor():
        reply = window.get_image(fixed_x, height // 2 - 50, 140, 100, X.ZPixmap, 0xffffffff)
        return np.frombuffer(reply.data, np.uint8).reshape(100, 140, 4)[:, :, :3].astype(np.int16)

    stable = neighbor() if side else None

    def command_sidebar():
        reply = window.get_image(390, 170, 250, min(350, height - 170), X.ZPixmap, 0xffffffff)
        return np.frombuffer(reply.data, np.uint8).copy()

    command_stable = command_sidebar() if command_center else None
    neighbor_error = 0.
    if side and np.ptp(stable) < 30:
        raise RuntimeError('No stationary text visible in the other pane')

    def capture():
        reply = window.get_image(x, crop_y, crop_w, crop_h, X.ZPixmap, 0xffffffff)
        return np.frombuffer(reply.data, np.uint8).reshape(crop_h, crop_w, 4)[:, :, :3].copy()

    # Track the sticky prompt and composer independently of terminal size.
    # This text fixture leaves a plain strip to the right of the numbered
    # rows. The two solid bands either side of it must never move.
    def column():
        reply = window.get_image((1750 if command_center else int(width * (.61 if side else .83))), 0, 1, height, X.ZPixmap, 0xffffffff)
        return np.frombuffer(reply.data, np.uint8).reshape(height, 4)[:, :3]

    desktop.screenshot(label + '-before')
    fixed = column()
    diff = np.diff(fixed.astype(np.int16), axis=0)
    edges = np.flatnonzero(np.any(np.abs(diff) > 8, axis=1)) + 1
    above, below = edges[edges < height // 2], edges[edges > height // 2]
    if not len(above) or not len(below):
        raise RuntimeError('Cannot locate transcript boundaries in right margin')
    top, bottom = int(above[-1]), int(below[0])
    if bottom - top < height // 3:
        raise RuntimeError(f'Fixture text reaches the tracking margin ({top}..{bottom})')
    header = slice(top - 12, top + 6)
    composer = slice(bottom - 6, bottom + 12)
    header_stable, composer_stable = True, True
    initial = capture()
    # Select ink near the vertical middle, excluding spaces between text rows.
    spread = np.ptp(initial, axis=2).sum(axis=1)
    center = 180
    candidates = range(center - 20, center + 20)
    row = max(candidates, key=lambda y: int(spread[y:y + 10].sum()))
    template = initial[row:row + 12].astype(np.int16)
    if np.ptp(template) < 30:
        raise RuntimeError('No visible text in middle-row tracking crop')
    frames = []
    origin = time.monotonic()
    next_event = origin + .04
    roundtrip = label.endswith('reverse')
    event = 0
    dispatched = []
    deadline = origin + 1.2 + .07 * len(buttons)
    while time.monotonic() < deadline:
        now = time.monotonic()
        if event < len(buttons) and now >= next_event:
            # xdotool click sleeps after each notch and misses the first
            # 100 ms of motion. Submit the pair without blocking readback.
            dispatched.append((time.monotonic() - origin) * 1000)
            xtest.fake_input(connection, X.ButtonPress, buttons[event])
            xtest.fake_input(connection, X.ButtonRelease, buttons[event])
            connection.flush()
            event += 1
            # Reverse during a short run; the expected final row is exactly
            # the starting row. Keep original report timing in the evidence.
            if rapid:
                next_event += .048 if roundtrip else .032
            else:
                next_event += .095 if roundtrip else .07
        pixels = capture()
        current = column()
        if side:
            neighbor_error = max(neighbor_error, float(np.abs(neighbor() - stable).mean()))
        if command_center and not np.array_equal(command_sidebar(), command_stable):
            raise RuntimeError('Command Center moved during pane scrolling')
        # Ignore subpixel background dithering on GPU surfaces. The actual
        # border has a contrast of over 25 and moves by a full pixel.
        error = np.abs(current.astype(np.int16) - fixed)
        header_stable &= error[header].max() <= 4
        composer_stable &= error[composer].max() <= 4
        # Sparse horizontal sampling keeps 4 ms readback practical. Every
        # candidate uses the identical glyph fragment from the original row.
        sampled = pixels[:, ::16].astype(np.int16)
        windows = np.lib.stride_tricks.sliding_window_view(sampled, 12, axis=0)
        windows = np.moveaxis(windows, -1, 1)
        losses = np.abs(windows[30:crop_h - 42] - template[:, ::16]).mean(axis=(1, 2, 3))
        best = int(losses.argmin()) + 30
        frames.append({'ms': (time.monotonic() - origin) * 1000,
                       'y': best - row, 'error': float(losses.min())})
        time.sleep(max(0, .004 - (time.monotonic() - now)))
    desktop.screenshot(label + '-after')
    connection.close()
    positions = [item['y'] for item in frames]
    sign = 1 if buttons[0] == 4 else -1
    # Ignore a single pixel of raster rounding when checking direction.
    peak = positions.index(max(positions)) if roundtrip else len(positions)
    reversals = sum((sign if i < peak else -sign) * (b - a) < -1
                    for i, (a, b) in enumerate(zip(positions, positions[1:])))
    distinct = len(set(positions))
    displacement = positions[-1]
    report = {'frames': frames, 'distinct_positions': distinct,
              'displacement_pixels': displacement, 'reversals': reversals,
              'input_notches': len(buttons), 'expected_direction': sign}
    changes = [f['ms'] for i, f in enumerate(frames) if i and positions[i] != positions[i - 1]]
    report['input_ms'] = dispatched
    report['first_motion_ms'] = round(changes[0] - dispatched[0], 1) if changes else None
    report['settle_ms'] = round(changes[-1] - dispatched[-1], 1) if changes else None
    if side:
        report['neighbor_error'] = neighbor_error
    report['worst_match_error'] = max(f['error'] for f in frames)
    report['header_unchanged'] = bool(header_stable)
    report['input_border_unchanged'] = bool(composer_stable)
    (desktop.output / (label + '.json')).write_text(json.dumps(report, indent=2))
    if neighbor_error > 1:
        raise RuntimeError(f'{label}: stationary pane changed during motion')
    if report['worst_match_error'] > 3:
        raise RuntimeError(f'{label}: row lost during redraw, see {desktop.output / (label + ".json")}')
    if roundtrip and (abs(displacement) > 1 or max(positions) < 2):
        raise RuntimeError(f'{label}: alternating input failed to return to its starting row')
    if (not roundtrip and sign * displacement < 2) or reversals:
        raise RuntimeError(f'{label}: travel failed or reversed: {report | {"frames": "see JSON"}}')
    if smooth and distinct < 4:
        raise RuntimeError(f'{label}: only {distinct} distinct positions')
    if not report['header_unchanged'] or not report['input_border_unchanged']:
        raise RuntimeError(f'{label}: fixed terminal chrome moved')
    return {key: value for key, value in report.items() if key != 'frames'}


def check_draft(desktop):
    """Interrupt scroll with typing and compare with a known unsent draft."""
    # These keys also have sidebar actions, including clipboard writes.
    token = "iylwargxziylwargxz"
    def image(label):
        with Image.open(desktop.screenshot('draft-' + label)) as source:
            return np.asarray(source.convert('RGB'), dtype=np.int16)[490:855,350:745]

    desktop.command('xdotool', 'mousemove', '--window', desktop.window, '1200', '420')
    time.sleep(.3)
    desktop.type(token, delay='45')
    time.sleep(.45)
    expected = image('reference')
    desktop.key('ctrl+u')
    time.sleep(.4)
    empty = image('cleared')
    # The editor can move back to the live edge when typing starts.
    # Compare only the text ink that changed when the line was cleared.
    mask = np.max(np.abs(expected - empty), axis=2) > 42
    if mask.sum() < 150:
        raise RuntimeError('Cannot identify text in the reference draft')

    connection = display.Display(desktop.env['DISPLAY'])
    try:
        xtest.fake_input(connection, X.ButtonPress, 4)
        xtest.fake_input(connection, X.ButtonRelease, 4)
        connection.flush()
        time.sleep(.045)
        desktop.type(token, delay='45')
    finally:
        connection.close()
    time.sleep(.45)
    actual = image('after-wheel')
    error = np.abs(actual - expected)[mask].mean()
    if error > 15:
        raise RuntimeError(f'Composer differed after wheel and typing ({error:.2f})')
    return {'draft_match_error': float(error), 'ink_pixels': int(mask.sum())}


def verify_return(out, prefix='', x=None):
    with Image.open(out / (prefix + 'up-before.png')) as first, Image.open(out / (prefix + 'down-after.png')) as last:
        x, y = x or first.width * 2 // 5, first.height // 2
        box = (x, y - 90, x + (150 if prefix else 260), y + 90)
        start, end = [np.asarray(im.crop(box).convert('RGB'), dtype=np.int16)
                      for im in (first, last)]
        if first.size != last.size or np.abs(start - end).mean() > 1:
            raise RuntimeError('Opposite notches did not return to the initial rows')


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--codex', type=Path, default=shutil.which('codex'))
    parser.add_argument('--allow-step', action='store_true', help='record baseline without requiring intermediate positions')
    parser.add_argument('--cjk', action='store_true',
                        help='use mixed Chinese text with JetBrainsMono Nerd Font Mono at 1.425 scale')
    parser.add_argument('frontends', nargs='+', metavar='NAME=PATH', help='one or more terminal binaries')
    parser.add_argument('--sidebar', action='store_true', help='check independent file and transcript motion')
    parser.add_argument('--rapid', action='store_true', help='exercise overlapping wheel gestures')
    parser.add_argument('--render-threads', type=int, default=2, help='Mesa software rendering threads (default 2)')
    parser.add_argument('--command-center', action='store_true', help='open Command Center beside conversation and file preview')
    parser.add_argument('--interrupt', action='store_true',
                        help='type into the composer while a sidebar wheel is in flight')
    parser.add_argument('--mode', choices=('block', 'chat'), default='block')
    args = parser.parse_args()
    if not 1 <= args.render_threads <= 64:
        parser.error('--render-threads must be between 1 and 64')
    if args.command_center and args.interrupt:
        parser.error('--interrupt types in the composer and cannot run inside /agents')
    if args.command_center and not args.sidebar:
        parser.error('--command-center needs --sidebar')
    if args.interrupt and not args.sidebar:
        parser.error('--interrupt needs --sidebar')
    if not os.environ.get('JTERM_PRIVATE_WHEEL_SMOKE'):
        env = os.environ.copy()
        for key in ('WAYLAND_DISPLAY', 'SWAYSOCK', 'DBUS_SESSION_BUS_ADDRESS'):
            env.pop(key, None)
        env['JTERM_PRIVATE_WHEEL_SMOKE'] = '1'
        return subprocess.call(['xvfb-run', '-a', '-s', ('-screen 0 2680x1500x24' if args.command_center else '-screen 0 1700x1100x24'),
                                'dbus-run-session', '--', sys.executable, __file__, *sys.argv[1:]], env=env)
    if os.environ.get('DISPLAY', '').split(':')[-1].split('.')[0] in ('', '0'):
        parser.error('private Xvfb desktop required')
    if not args.codex or not os.access(args.codex, os.X_OK):
        parser.error('provide the Codex executable')
    if ctypes.CDLL(None, use_errno=True).prctl(36, 1, 0, 0, 0):
        raise OSError(ctypes.get_errno(), 'Could not become a subreaper')
    os.umask(0o077)
    args.output = args.output.resolve()
    args.output.mkdir(parents=True, exist_ok=False)
    m = helper()
    base = m.load_fixture(HERE.parents[1] / 'frost/scripts/native_codex_responses_fixture.py')
    if args.command_center:
        base.PROMPT = '☁️ 优化五终端 Codex CLI 体验'
    results = {}
    manifest = {'mode': args.mode, 'cjk': args.cjk, 'sidebar': args.sidebar, 'interrupt': args.interrupt, 'command_center': args.command_center,
                'rapid': args.rapid, 'render_threads': args.render_threads,
                'cli': subprocess.check_output([args.codex, '--version'], text=True, timeout=10).strip(),
                'binaries': {}}
    profile = {}
    if args.cjk:
        family = 'JetBrainsMono Nerd Font Mono'
        actual = subprocess.check_output(['fc-match', '-f', '%{family}', family], text=True)
        if family not in actual:
            parser.error('--cjk requires JetBrainsMono Nerd Font Mono')
        profile = dict(font=family + ' 12px', font_scale=1.425)
    profile['render_threads'] = args.render_threads
    burst = 5 if args.rapid else 3
    for target in args.frontends:
        name, _, binary = target.partition('=')
        if name in results or not os.access(binary, os.X_OK):
            parser.error(f'invalid or duplicate target {target}')
        if name not in m.APPS:
            parser.error(f'unknown target {name!r}')
        manifest['binaries'][name] = hashlib.sha256(Path(binary).read_bytes()).hexdigest()
        out = args.output / name
        with base.LoopbackResponses() as fixture:
            env, work = m.prepare(base, fixture, out, args.codex.resolve())
            if args.sidebar:
                source = work / '文件.rs'
                rng = random.Random(54565)
                source.write_text(''.join('fn test_' + ''.join(
                    rng.choice('abcdefghjkmnpqrstuvwxyz23456789') for _ in range(12)
                ) + '() {}\n' for _ in range(400)))

            class Handler(base.Handler):
                def stream(self, fixture):
                    rng = random.Random(73411)
                    prefix, length = ('代码片段', 49) if args.cjk else ('ROW-', 65)
                    if args.sidebar:
                        length = 30
                    lines = [f'{prefix}{n:04d} ' + ''.join(
                        rng.choice('abcdefghjkmnpqrstuvwxyz23456789') for _ in range(length)
                    ) for n in range(400)]
                    body = '```text\n' + '\n'.join(lines) + '\n```'
                    if args.sidebar:
                        body += (f'\n\n[{m.LINK}]({source}#L150)\n\nOne\n\nTwo\n\nThree'
                                 f'\n\n[{m.SECOND_LINK}]({source}#L250)')
                    for kind, fields in [('response.created', {'response': {'id': 'wheel'}}),
                                         ('response.output_item.added', {'item': base.message('')}),
                                         ('response.output_text.delta', {'delta': body}),
                                         ('response.output_item.done', {'item': base.message(body)}),
                                         ('response.completed', {'response': {'id': 'wheel', 'end_turn': True,
                                          'usage': {'input_tokens': 1, 'output_tokens': 1, 'total_tokens': 2}}})]:
                        self.wfile.write(base.sse(kind, **fields))
                        self.wfile.flush()
                    fixture.record('response-completed-flushed')
            fixture.server.RequestHandlerClass = Handler
            launch = shlex.join([str(out / 'bin/codex'), '--no-daemon', base.PROMPT])
            Path(env['SHELL']).write_text('#!/bin/sh\ncd ' + shlex.quote(str(work)) + '\nexport SHELL=/bin/sh\nexec ' + launch + '\n')
            size = (2510, 1330) if args.command_center else ((1592, 900) if args.sidebar or name not in m.GTK_APPS else m.WINDOW_SIZE)
            with m.native_app(name, Path(binary).resolve(), out, env, work, args.mode,
                              'wgpu', initial_size=size, **profile) as (app, child_env):
                desktop = m.NativeWindow(app, child_env, out, size)
                if name == 'aether':
                    desktop.key('ctrl+shift+t')
                    time.sleep(1.25)
                    command = ['env', *(f'{k}={child_env[k]}' for k in ('CODEX_HOME', 'NO_PROXY', 'no_proxy')),
                               child_env['SHELL']]
                    desktop.type(shlex.join(command), delay='2')
                    desktop.key('Return')
                m.wait_for(lambda: fixture.claimed, 'fixture response', app)
                fixture.wait_receipt('response-completed-flushed')
                time.sleep(3)
                if args.sidebar:
                    first, _ = m.wait_for(lambda: m.file_links(desktop, 'reply'), 'file links', app)
                    desktop.click(*first)
                    time.sleep(.65)
                    desktop.key('ctrl+x')
                    time.sleep(.12)
                    desktop.key('c')
                    time.sleep(.2)
                desktop.command('xdotool', 'mousemove', '--window', desktop.window, '700', '350')
                desktop.key('Prior')
                time.sleep(.5)
                if args.command_center:
                    desktop.type('/agents', delay='80')
                    time.sleep(.4)
                    desktop.key('Return')
                    time.sleep(.8)
                    desktop.screenshot('command-center')
                results[name] = {}
                if args.interrupt:
                    results[name] = check_draft(desktop)
                    print(name, results[name], flush=True)
                    continue
                for side in (('file', 'conversation') if args.sidebar else (None,)):
                    prefix = side + '-' if side else ''
                    x = None
                    if side:
                        x = ((2060 if side == 'file' else 900) if args.command_center else (1200 if side == 'file' else 510))
                        desktop.command('xdotool', 'mousemove', '--window', desktop.window, str(x), '420')
                        time.sleep(.2)
                    for label, buttons in [('up', [4]), ('down', [5]), ('burst', [4] * burst),
                                           ('reverse', [4, 4, 5, 5])]:
                        key = prefix + label
                        results[name][key] = trace(desktop, key, buttons, not args.allow_step, side, args.command_center, args.rapid)
                        print(name, key, results[name][key], flush=True)
                    step = results[name][prefix + 'up']['displacement_pixels']
                    verify_return(out, prefix, x)
                    # Fractional strides can round in different directions.
                    if abs(results[name][prefix + 'burst']['displacement_pixels'] - burst * step) > (burst + 1) // 2:
                        raise RuntimeError('Burst changed the travel per step')
    (args.output / 'manifest.json').write_text(json.dumps(manifest, indent=2))
    (args.output / 'results.json').write_text(json.dumps(results, indent=2))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
