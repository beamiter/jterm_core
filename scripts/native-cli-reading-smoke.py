#!/usr/bin/env python3
"""Exercise active CLI reading in real frontends on a private Xvfb display.

A local raw-TTY Codex or Claude fixture renders uniquely
numbered, machine-readable color bars and records input. Evidence comes from
displayed pixels, not the frontend's own claims about its scroll position.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import runpy
import select
import shlex
import shutil
import signal
import subprocess
import sys
import time

import numpy as np
from PIL import ImageGrab


COLORS = [(241, 88, 200), (240, 190, 40), (50, 200, 230)]
EDGE_COLOR = (67, 233, 143)
FIXTURE = r'''#!PYTHON
import json, os, select, sys, termios, time, tty
from pathlib import Path
root = Path(os.environ['CLI_READING_PROBE'])
fd = sys.stdin.fileno()
old = termios.tcgetattr(fd)
fifo = os.open(root / 'control', os.O_RDWR | os.O_NONBLOCK)
next_row = 0
mark_edge = os.environ.get('CLI_READING_EDGE') == '1'
workload = os.environ.get('CLI_READING_WORKLOAD', 'plain')
heading = os.environ.get('CLI_READING_HEADING', '')
labels = json.loads(os.environ.get('CLI_READING_LABELS', '{}'))
mixed = ('编译 ./源/a.rs:42:11', '日志 👩🏽‍💻 é终端', 'read ./logs/session.log:24')
bars = {}
def bar(number):
    code = number % 1024
    if code not in bars:
        parts = ['\033[38;2;241;88;200m▀▀']
        for shift in reversed(range(10)):
            color = '50;200;230' if code & (1 << shift) else '240;190;40'
            parts.append('\033[38;2;' + color + 'm▀')
        parts.append('\033[38;2;241;88;200m▀▀')
        bars[code] = ''.join(parts)
    return bars[code]

def rows(count):
    global next_row
    started = time.monotonic()
    out = ['\r\033[2K']
    # Keep one cycle of the 10-bit pattern in memory even at --lines 1000000.
    end = next_row + count
    for start in range(next_row, end, 1024):
        for number in range(start, min(start + 1024, end)):
            if heading and next_row == 0 and number == end - 128:
                out.append(heading)
            out.append(bar(number))
            if mark_edge and next_row == 0 and number == end - 1:
                out.append('\033[38;2;67;233;143m▀▀')
            label = mixed[number % len(mixed)] if workload == 'mixed' else 'continuous session history'
            if labels and next_row == 0:
                label = labels.get(str(end - number), label)
            out.append('\033[0m ROW %04d %s\r\n' % (number, label))
        if start + 1024 < end:
            sys.stdout.write(''.join(out))
            out.clear()
    next_row += count
    out.append('codex> reading fixture (q exits)')
    sys.stdout.write(''.join(out))
    sys.stdout.flush()
    flushed = time.monotonic()
    state = root / 'state.tmp'
    state.write_text(json.dumps({'rows': next_row, 'argv': sys.argv, 'workload': workload,
        'write_seconds': flushed - started, 'flushed': flushed,
        'claude_classic': os.environ.get('CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN')}))
    state.replace(root / 'state.json')
try:
    tty.setraw(fd)
    if os.environ.get('CLI_READING_SESSION_SCOPE') == '1':
        # Known inline agents may request mouse reports. Wheel history must
        # still have the same owner and range as the host scrollbar.
        sys.stdout.write('\033[?1000h\033[?1006h')
    rows(int(os.environ.get('CLI_READING_INITIAL_LINES', '220')))
    if os.environ.get('CLI_READING_SESSION_SCOPE') == '1':
        # Repaint transient UI with real synchronized-output sequences. These
        # frames must not become copies of old composers in reading history.
        for frame in range(3):
            sys.stdout.write('\033[?2026h\r\033[2KOLD_REPAINT_COMPOSER_%d\033[?2026l' % frame)
            sys.stdout.flush()
            time.sleep(.03)
        sys.stdout.write('\033[?2026h\r\033[2Kcodex> reading fixture (q exits)\033[?2026l')
        sys.stdout.flush()
        # A temporary transcript/editor screen is not part of the primary
        # conversation. Neither synchronized snapshots nor its line transfers
        # may reappear in the session after returning from the alternate screen.
        sys.stdout.write('\033[?1049h\033[?2026h')
        for number in range(900, 940):
            sys.stdout.write('\033[38;2;241;88;200m▀▀')
            for shift in reversed(range(10)):
                color = '50;200;230' if number & (1 << shift) else '240;190;40'
                sys.stdout.write('\033[38;2;' + color + 'm▀')
            sys.stdout.write('\033[38;2;241;88;200m▀▀\033[0m ALT_COMPOSER_FRAME\r\n')
        sys.stdout.write('\033[?2026l\033[3J\033[?1049l')
        sys.stdout.flush()
    pending = b''
    while True:
        ready, _, _ = select.select([fd, fifo], [], [], 1)
        if fd in ready:
            data = os.read(fd, 4096)
            with (root / 'received.bin').open('ab') as log:
                log.write(data)
            if b'q' in data:
                break
        if fifo in ready:
            pending += os.read(fifo, 4096)
            while b'\n' in pending:
                command, pending = pending.split(b'\n', 1)
                if command.startswith(b'append '):
                    rows(int(command.split()[1]))
finally:
    termios.tcsetattr(fd, termios.TCSANOW, old)
    os.close(fifo)
    print('\r\nfixture finished', flush=True)
'''

PRELUDE = r'''#!PYTHON
import sys
for number in range(512, 640):
    out = ['\033[38;2;241;88;200m▀▀']
    for shift in reversed(range(10)):
        color = '50;200;230' if number & (1 << shift) else '240;190;40'
        out.append('\033[38;2;' + color + 'm▀')
    out.append('\033[38;2;241;88;200m▀▀\033[0m PRE_SESSION_SHELL_%04d\n' % number)
    sys.stdout.write(''.join(out))
sys.stdout.flush()
'''

PROFILE = r'''export HISTFILE=/dev/null
set -o history
unset HISTCONTROL HISTIGNORE HISTTIMEFORMAT
__probe_ready=0
__probe_running=0
__probe_sequence=0
__probe_start() {
    [[ $__probe_ready == 1 && $BASH_COMMAND != __probe_prompt ]] || return
    __probe_ready=0
    __probe_running=1
    ((__probe_sequence++)) || :
    local command encoded='' ch i LC_ALL=C
    command=$(builtin history 1)
    command=${command#*[0-9]  }
    for ((i=0; i<${#command}; i++)); do
        ch=${command:i:1}
        case $ch in
            [a-zA-Z0-9._~-]) encoded+=$ch ;;
            *) printf -v encoded '%s%%%02X' "$encoded" "'$ch" ;;
        esac
    done
    printf '\e]133;C;id=reading-%s;cmdline_url=%s\a' "$__probe_sequence" "$encoded"
}
__probe_prompt() {
    local status=$?
    if [[ $__probe_running == 1 ]]; then
        printf '\e]133;D;%s;id=reading-%s\a' "$status" "$__probe_sequence"
    fi
    __probe_running=0
    printf '\e]133;A\a'
    __probe_ready=1
    printf '%s\n' "$__probe_sequence" > "$CLI_READING_PROBE/shell-ready"
}
PROMPT_COMMAND=__probe_prompt
PS0=''
PS1='probe> \[\e]133;B\a\]'
trap '__probe_start' DEBUG
'''


def visible_rows(frame, crop_left=330, crop_right=600, *, grid=None):
    """Decode 10-bit row IDs and their actual screen positions from color bars."""
    # Sample just the fixture's bar columns. Full-window color arithmetic can
    # consume most of a frame on software-rendered CI and miss real motion.
    pixels = np.asarray(frame)[:, crop_left:crop_right, :3].astype(np.int16)
    pink = np.max(np.abs(pixels - COLORS[0]), axis=2) < 10
    ys = np.flatnonzero(pink.sum(axis=1) > 18)
    groups = np.split(ys, np.flatnonzero(np.diff(ys) > 1) + 1)
    decoded = []
    for group in groups:
        if not len(group):
            continue
        y = int(group[len(group) // 2])
        xs = np.flatnonzero(pink[y])
        if len(xs) < 16:
            continue
        # Font rasterizers may leave a subpixel seam between block glyphs.
        # The two sentinel cells at either end establish all 14 cell centers.
        cell = (int(xs[-1]) + 1 - int(xs[0])) / 14
        x = int(xs[0])
        # A pinned command label may occlude the right sentinel while all
        # ten data cells remain visible. Reuse a complete row's measured
        # pitch only at the same left edge and with both leading cells.
        if grid is not None and x + crop_left == grid['x']:
            pitch = grid['cell']
            if (x + 12 * pitch <= pixels.shape[1]
                    and all(pink[y, int(x + i * pitch)] for i in (.5, 1.5))):
                cell = pitch
        value = 0
        valid = True
        for bit in range(10):
            at = int(x + (2.5 + bit) * cell)
            if at >= pixels.shape[1]:
                valid = False
                break
            distances = [np.max(np.abs(pixels[y, at] - color)) for color in COLORS[1:]]
            if min(distances) > 10:
                valid = False
                break
            value = value * 2 + int(distances[1] < distances[0])
        if valid:
            decoded.append({'id': value, 'y': int(group[0]), 'height': len(group), 'x': x + crop_left,
                            'cell': cell})
    return decoded


def page_overlap(before, after):
    """A sliver of a clipped marker is not a readable shared line."""
    def full_bars(rows):
        height = max(row['height'] for row in rows)
        return {row['id'] for row in rows if row['height'] == height}

    return sorted(full_bars(before) & full_bars(after))


def anchor_displacement(anchor, visible):
    """Return signed displacement of the same numbered row, or None if lost."""
    points = [r['y'] for r in visible if r['id'] == anchor['id']]
    return points[0] - anchor['y'] if len(points) == 1 else None


def drag_motion(app, xdo, report, *, queue_tail=False):
    """Optionally accumulate the last five motions and release in the X11 queue."""
    x, y = report['grab']
    target = report['target_y']
    paused = False
    try:
        for i in range(1, 9):
            if queue_tail and i == 4:
                time.sleep(0.4)
                # Only signal the child launched by this dedicated probe.
                app.send_signal(signal.SIGSTOP)
                paused = True
                until = time.monotonic() + 3
                while not os.waitid(os.P_PID, app.pid, os.WSTOPPED | os.WNOHANG):
                    if time.monotonic() >= until:
                        raise TimeoutError('frontend did not stop before queued motion')
                    time.sleep(0.01)
                report['batch'] = dict(stopped_ns=time.monotonic_ns(), positions=[])
            pos = round(y + (target - y) * i / 8)
            xdo('mousemove', x, pos)
            if paused:
                report['batch']['positions'].append(pos)
            time.sleep(0.015)
        xdo('mouseup', 1)
    finally:
        if paused:
            app.send_signal(signal.SIGCONT)
            if 'batch' in report:
                report['batch']['resume_ns'] = time.monotonic_ns()


def observe_latest_drag(capture, decode, consecutive, expected, report, late_path):
    """Return only the original 400 ms frame, even if later pixels reach the edge."""
    released = time.monotonic_ns()
    check_ms, horizon_ms, period_ms = 400, 1200, 50
    time.sleep(check_ms / 1000)
    started = time.monotonic_ns()
    original = capture()
    ended = time.monotonic_ns()
    samples = []
    report.update(mouseup_return_ns=released, check_ms=check_ms, horizon_ms=horizon_ms, period_ms=period_ms,
                  expected_last_id=expected, samples=samples,
                  late_observed_ms=None, late_over_check_ms=None)

    def record(frame, begin, end):
        ids = [row['id'] for row in decode(frame)]
        valid = len(ids) >= 4 and consecutive(ids)
        match = valid and ids[-1] == expected
        samples.append(dict(start_ms=(begin - released) / 1e6, end_ms=(end - released) / 1e6,
                            rows=len(ids), last_id=ids[-1] if ids else None,
                            valid=valid, matched=match))
        return match

    # The PNG encoder can obscure the whole delay. Sample in memory before
    # saving either frame. Missed slots are skipped and no input is retried.
    try:
        report['matched_at_check'] = record(original, started, ended)
        if report['matched_at_check']:
            return original
        deadline = released + horizon_ms * 1_000_000
        for ms in range(check_ms + period_ms, horizon_ms, period_ms):
            delay = released + ms * 1_000_000 - time.monotonic_ns()
            if delay < 0:
                continue
            time.sleep(delay / 1e9)
            begin = time.monotonic_ns()
            if begin >= deadline:
                break
            frame = capture()
            end = time.monotonic_ns()
            if record(frame, begin, end) and end <= deadline:
                report['late_observed_ms'] = (end - released) / 1e6
                report['late_over_check_ms'] = (end - released - check_ms * 1_000_000) / 1e6
                frame.save(late_path)
                break
    except Exception as error:
        # Diagnostics may never replace the original frame or its failure.
        report['diagnostic_error'] = str(error)
    return original


def painted_edge(frame, rows, expected):
    """Distinguish the final bar from earlier rows with the same 10-bit ID."""
    if not rows or rows[-1]['id'] != expected % 1024:
        return False
    row = rows[-1]
    y = row['y'] + row['height'] // 2
    for offset in (14.5, 15.5):
        x = int(row['x'] + offset * row['cell'])
        if x >= frame.width or y >= frame.height:
            return False
        rgb = frame.getpixel((x, y))[:3]
        if any(abs(a - b) >= 10 for a, b in zip(rgb, EDGE_COLOR)):
            return False
    return True


def scrollbar_thumb(frame, document, app):
    """Locate the active session thumb in the fixed-size fixture's right margin."""
    pixels = np.asarray(frame)[:, :, :3].astype(np.int16)
    low = document[0]['y']
    row_height = document[1]['y'] - low
    if app in ['anvil', 'forge'] and document[0]['id'] == 0:
        # At the start of an inset CLI the echoed launch command sits
        # above row zero. The active thumb begins beside that command.
        low = max(0, low - 2 * row_height)
    # The last marker is followed by the live prompt and up to one blank
    # allocation row. Include the full thumb when it reaches the rail end.
    high = min(730, document[-1]['y'] + 4 * row_height)
    strip = pixels[low:high, 1020:1095]
    minimum, maximum, spread = strip.min(2), strip.max(2), np.ptp(strip, axis=2)
    neutral = (((minimum > 65) & (maximum < 210) & (spread < 65))
               | ((minimum < 180) & (maximum > 100) & (spread > 35)))

    def bands(mask):
        candidates = []
        for x in range(mask.shape[1]):
            ys = np.flatnonzero(mask[:, x])
            for group in np.split(ys, np.flatnonzero(np.diff(ys) > 1) + 1):
                if 20 < len(group) < (high - low) * 0.6:
                    candidates.append((len(group), x + 1020, int(group[0]) + low,
                                       int(group[-1]) + low))
        return candidates

    candidates = bands(neutral)
    if not candidates and app in ['anvil', 'forge']:
        # A directly launched child can leave a low-contrast rail over
        # an opaque canvas. Do not mix faint bands with ordinary ones:
        # the gradient beneath an inset session can mimic a dark thumb.
        base = np.percentile(minimum, 20, axis=0)
        faint = (minimum > 42) & (maximum < 130) & (spread < 50) & (minimum > base + 15)
        candidates = bands(faint)
    assert candidates, 'visible draggable native session scrollbar'
    # GTK can expose both the outer transcript scrollbar and a much
    # thinner inner active-session thumb. The latter is the leftmost
    # vertical band in this fixture's otherwise empty right margin.
    # Taking the tallest band can drag the outer document instead.
    if app in ['anvil', 'forge']:
        first = min(candidates, key=lambda item: item[1])
        band = [item for item in candidates if abs(item[2] - first[2]) <= 2
                and abs(item[3] - first[3]) <= 2]
        length, x, top, bottom = max(band)
    else:
        band = candidates
        length, x, top, bottom = max(band)
    columns = [c[1] for c in band if c[0] >= length - 2 and abs(c[2] - top) <= 2]
    return int(np.median(columns)), (top + bottom) // 2


def adopt_fixture_helpers(result):
    """Only a standalone probe may take ownership of all newly adopted children."""
    scripts = Path(__file__).resolve().parent
    drivers = ('native-cli-reading-smoke.py', 'native-long-history-smoke.py',
               'native-transcript-canvas-smoke.py', 'native-reader-transition-smoke.py',
               'native-terminal-find-smoke.py')
    if Path(sys.argv[0]).resolve() not in {scripts / name for name in drivers}:
        raise RuntimeError('run the native probe in a dedicated process')
    helper = runpy.run_path(str(scripts / 'terminal-performance/native-resource-processes.py'))
    if helper['owned_child_pids']():
        raise RuntimeError('native probe already has child processes')
    result['owned_child_subreaper'] = helper['enable_subreaper']()
    return helper['reap_owned_helpers']


def finish_fixture(out, result, processes, logs, reap):
    """Wait for the GUI and Xvfb before reaping detached session hosts."""
    try:
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
        if reap is not None:
            teardown = result['fixture_helper_teardown'] = reap()
            if teardown['remaining']:
                raise RuntimeError('owned fixture helpers still running')
    except Exception as error:
        result['fixture_cleanup_error'] = str(error)
        if result.get('status') != 'fail':
            result.update(status='fail', error=str(error))
            raise
    finally:
        for log in logs:
            log.close()
        (out / 'result.json').write_text(json.dumps(result, indent=2))


def main(argv=None, *, long_history=False):
    parser = argparse.ArgumentParser(description=__doc__)
    frontends = ['anvil', 'forge', 'ember', 'frost']
    if long_history:
        frontends.insert(0, 'aether')
    parser.add_argument('app', choices=frontends)
    parser.add_argument('mode', choices=['block', 'chat', 'execute'] if long_history else ['block', 'chat'])
    parser.add_argument('--provider', choices=['codex', 'claude'], default='codex')
    parser.add_argument('--workload', choices=['plain', 'mixed'], default='plain',
                        help='mix CJK, joined emoji, combining marks and file locations into the rows')
    parser.add_argument('--direct', action='store_true',
                        help='launch exact CLI argv without an OSC-integrated shell')
    parser.add_argument('--session-scope', action='store_true',
                        help='verify session-only history, repaint exclusion and wheel ownership')
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    if not long_history:
        parser.add_argument('--queue-drag-tail', action='store_true',
                            help='pause the test frontend to queue motions 4 to 8 and release on the return drag')
    if long_history:
        parser.add_argument('--lines', type=int, default=100000)
        parser.add_argument('--frost-renderer', choices=('tiny-skia', 'wgpu'),
                            help='select Frost backend for an explicit software renderer comparison')
        parser.add_argument('--trace-anchor', action='store_true',
                            help='record all visible markers and check the center while new output arrives in history')
        parser.add_argument('--wheel-trials', type=int, default=0, choices=range(0, 31),
                            metavar='0..30', help='additional idle wheel trials (python-xlib)')
    args = parser.parse_args(argv)
    if long_history and not 1000 <= args.lines <= 1000000:
        parser.error('--lines must be between 1000 and 1000000')
    if getattr(args, 'frost_renderer', None) and args.app != 'frost':
        parser.error('--frost-renderer applies to Frost only')
    if args.mode == 'execute':
        if args.app != 'aether' or args.session_scope:
            parser.error('execute probes the Aether command tab only, without shell session integration')
        args.direct = True
    elif args.app == 'aether' and args.direct:
        parser.error('Aether Block and Chat require jsh. Use execute for a direct command tab.')
    return run_probe(args, long_history=long_history)


def fixture_environment(out):
    """Use a fixed shell and private workbench for the color and row probes."""
    # A caller's NO_COLOR or custom prompt can erase the jsh readiness
    # marker. Keep only the executable and graphics paths, as in Quick Select.
    env = {key: os.environ[key] for key in ('LD_LIBRARY_PATH', 'VK_DRIVER_FILES')
           if key in os.environ}
    home = out / 'home'
    env.update(PATH=os.environ.get('PATH', os.defpath), HOME=str(home), USER='Test',
               XDG_CONFIG_HOME=str(home / '.config'), XDG_DATA_HOME=str(home / '.local/share'),
               XDG_STATE_HOME=str(home / '.local/state'), XDG_CACHE_HOME=str(home / '.cache'),
               XDG_RUNTIME_DIR=str(out / 'runtime'), XDG_SESSION_TYPE='x11',
               JTERM_WORKSPACE_STATE_DIR=str(out / 'workspace'), CLI_READING_PROBE=str(out),
               SHELL='/bin/bash', LANG='C.UTF-8', TERM='xterm-256color',
               LIBGL_ALWAYS_SOFTWARE='1', GDK_BACKEND='x11', GSK_RENDERER='cairo',
               ICED_BACKEND='tiny-skia', RUST_LOG='warn')
    return env


def run_probe(args, *, long_history=False, reader_test=None):
    """Run native input/pixel checks, with an explicit limited long-history scope."""
    initial_lines = args.lines if long_history else 220
    scope = 'through-wheel-up' if long_history else 'full-cli-reading'
    os.umask(0o077)
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False, mode=0o700)
    task_home = out / 'home'
    task_home.mkdir(mode=0o700)
    runtime = out / 'runtime'
    runtime.mkdir(mode=0o700)
    (out / 'bin').mkdir()
    fixture = out / ('bin/' + args.provider)
    # Give the fixture the same process identity as the requested CLI on
    # Linux. A shebang alone would identify the foreground process as Python.
    interpreter = runtime / args.provider
    shutil.copyfile(Path(sys.executable).resolve(), interpreter)
    interpreter.chmod(0o700)
    source = out / f'{args.provider}-fixture.py'
    source.write_text(FIXTURE)
    # Relocated Python installations can discover their standard library
    # relative to the original executable only. Supply the original prefix
    # to this child alone, preserving its copied process identity.
    fixture.write_text(f'#!/bin/sh\nexport PYTHONHOME={shlex.quote(sys.base_prefix)}\n'
                       f'exec {shlex.join([str(interpreter), str(source)])} "$@"\n')
    fixture.chmod(0o700)
    prelude = out / 'bin/session-prelude'
    prelude.write_text(PRELUDE.replace('#!PYTHON', '#!' + sys.executable, 1))
    prelude.chmod(0o700)
    os.mkfifo(out / 'control')
    for name in ['.bashrc', '.bash_profile']:
        (task_home / name).write_text(PROFILE)
    env = fixture_environment(out)
    if args.app == 'frost' and getattr(args, 'frost_renderer', None):
        env['ICED_BACKEND'] = args.frost_renderer
        if args.frost_renderer == 'wgpu' and 'WGPU_BACKEND' in os.environ:
            env['WGPU_BACKEND'] = os.environ['WGPU_BACKEND']
    if args.app == 'aether':
        env.update(WEBKIT_DISABLE_DMABUF_RENDERER='1')
        if args.direct:
            env.update(AETHER_AGENT_WORKSPACE='0', GIO_USE_VFS='local')
        else:
            env['AETHER_STARTUP'] = args.mode
        if not args.direct and not shutil.which('jsh', path=env['PATH']):
            raise RuntimeError('Aether Block and Chat checks require jsh on PATH')
    if args.provider == 'codex':
        env['JTERM_AGENT_SCROLLBACK'] = '1'
    env['CLI_READING_INITIAL_LINES'] = str(initial_lines)
    env['CLI_READING_WORKLOAD'] = args.workload
    if reader_test is not None:
        env['CLI_READING_HEADING'] = reader_test.heading
        if getattr(reader_test, 'labels', None):
            env['CLI_READING_LABELS'] = json.dumps(reader_test.labels)
    env['CLI_READING_EDGE'] = '1' if long_history else '0'
    if args.session_scope:
        env['CLI_READING_SESSION_SCOPE'] = '1'
    # Make discovery possible before the frontend prepares the child's PATH
    # shim. A shell profile must not accidentally prepend the fixture again
    # above that shim and bypass the integration being tested.
    env['PATH'] = str(out / 'bin') + os.pathsep + env['PATH']
    config_dir = Path(env['XDG_CONFIG_HOME']) / args.app
    config_dir.mkdir(parents=True)
    if args.app == 'aether':
        (config_dir / 'workbench.json').write_text(json.dumps({'shared_eva': False}))
        # Launch by a short, fixed name. Only this fixture writes the PTY
        # workload, regardless of quoting or non-ASCII in the temporary path.
        launch_env = ['env', 'CLI_READING_PROBE=' + str(out),
                      'CLI_READING_INITIAL_LINES=' + str(initial_lines), 'CLI_READING_EDGE=1',
                      'CLI_READING_WORKLOAD=' + args.workload]
        if args.provider == 'claude':
            launch_env.append('CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN=1')
        launch = shlex.join(launch_env + [str(fixture)] +
                            (['--no-alt-screen'] if args.provider == 'codex' else []))
        program = out / 'bin' / 'showfixture'
        program.write_text('#!/bin/sh\nexec ' + launch + '\n')
        program.chmod(0o700)
    shell = str(fixture) if args.direct else '/bin/bash'
    config = (f'shell = {json.dumps(shell)}\nterminal_mode = "{args.mode}"\n'
              'opacity = 1.0\nascii_organism_enabled = false\n')
    if args.app in ['anvil', 'forge']:
        config += 'font = "DejaVu Sans Mono 13"\n'
    if args.app == 'ember':
        config += 'app_renderer = "glow"\n'
    if args.app in ['ember', 'frost']:
        config += 'scrollbar_visibility = "always"\n'
    (config_dir / 'config.toml').write_text(config)
    (config_dir / 'config.toml').chmod(0o600)
    result = {'app': args.app, 'mode': args.mode, 'provider': args.provider, 'direct': args.direct,
              'session_scope': args.session_scope, 'workload': args.workload,
              'renderer': 'Xvfb/software',
              'scope': scope, 'generated_lines': initial_lines,
              'full_cli_reading_suite': not long_history,
              'skipped_checks': ['page-down', 'scrollbar-drag', 'session-boundary',
                                 'received-input'] if long_history else [],
              'row_id_encoding': '10-bit modulo 1024' if long_history else '10-bit',
              'history_retention': 'bounded by frontend configuration',
              'measurement': 'Xvfb software display, input dispatch through observed pixels',
              'binary_sha256': hashlib.sha256(args.binary.read_bytes()).hexdigest()}
    if args.app == 'frost':
        result['requested_backend'] = env['ICED_BACKEND']
        result['requested_wgpu_backend'] = env.get('WGPU_BACKEND')
    processes, logs = [], []

    def run(*command, check=True):
        return subprocess.run(command, env=env, capture_output=True, text=True,
                              timeout=10, check=check)

    def xdo(*command):
        return run('xdotool', *map(str, command))

    def capture(name=None):
        frame = ImageGrab.grab(xdisplay=env['DISPLAY'])
        if name:
            frame.save(out / (name + '.png'))
        return frame

    def wait_for(predicate, description, seconds=15):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            value = predicate()
            if value:
                return value
            time.sleep(0.05)
        raise AssertionError('timed out waiting for ' + description)

    def decode(frame):
        return visible_rows(frame, 165, 750) if args.app == 'aether' else visible_rows(frame)

    def consecutive(ids):
        expected = range(ids[0], ids[0] + len(ids))
        return ids == ([n % 1024 for n in expected] if long_history else list(expected))

    def rows(name, frame=None):
        if frame is None:
            frame = capture(name)
        else:
            frame.save(out / (name + '.png'))
        decoded = decode(frame)
        assert len(decoded) >= 4, f'{name}: fewer than four visible transcript rows'
        ids = [r['id'] for r in decoded]
        assert consecutive(ids), f'{name}: discontinuous rows: {ids}'
        result[name] = decoded
        return decoded

    def sample_motion(name, action):
        before = rows(name + '-before')
        start = time.monotonic()
        action()
        # Keep expensive PNG and marker decoding outside the sampling loop.
        # Waiting an additional 1/90 s *after* decoding hid the motion itself
        # on slower hosts. Pace each capture from the start of the previous one.
        samples, frames, times = [], [], []
        # Keep the original observation horizon as well as the denser
        # samples. Software renderers can deliver the last intermediate frame
        # after 330 ms. A bounded loop avoids waiting for an expected result.
        while len(frames) < 60:
            previous = time.monotonic()
            frames.append(capture())
            times.append(time.monotonic() - start)
            if len(frames) >= 30 and times[-1] >= 0.65:
                break
            time.sleep(max(0.0, previous + 1 / 90 - time.monotonic()))
        for frame, elapsed in zip(frames, times):
            decoded = decode(frame)
            assert len(decoded) >= 4, name + ': blank intermediate frame'
            ids = [r['id'] for r in decoded]
            assert consecutive(ids), name + ': discontinuous intermediate frame'
            samples.append({'seconds': elapsed, 'rows': decoded})
        frames[0].save(out / (name + '.gif'), save_all=True, append_images=frames[1:],
                       duration=18, loop=0)
        after = rows(name + '-after')
        signatures = {(s['rows'][0]['id'], s['rows'][0]['y'], s['rows'][0]['height']) for s in samples}
        result[name] = {'positions': len(signatures), 'samples': samples,
            'input_to_first_observed_change_ms': next((sample['seconds'] * 1000 for sample in samples
                if (sample['rows'][0]['id'], sample['rows'][0]['y']) !=
                   (before[0]['id'], before[0]['y'])), None)}
        assert before[0]['id'] != after[0]['id'], name + ': history did not move'
        if name == 'wheel-up':
            # Counting distinct positions alone can reward a stale text node
            # sliding in the wrong direction at a whole-row boundary. Follow
            # one exact middle row from the input frame to the settled view.
            witness = before[len(before) // 2]
            trajectory = [witness['y']]
            for frame_rows in [sample['rows'] for sample in samples] + [after]:
                point = next((row for row in frame_rows if row['id'] == witness['id']), None)
                assert point is not None, 'wheel lost the middle reading anchor'
                trajectory.append(point['y'])
            result[name].update(tracked_row=witness['id'], tracked_y=trajectory)
            assert trajectory[-1] > trajectory[0], 'wheel travelled in the wrong direction'
            assert all(b >= a - 1 for a, b in zip(trajectory, trajectory[1:])), (
                f'wheel moved backwards across a row boundary: {trajectory}')
        return before, after

    def drag_scrollbar(name, target_y, *, expected_last_id=None):
        frame = capture()
        before = rows(name + '-before', frame)
        x, y = scrollbar_thumb(frame, before, args.app)
        xdo('mousemove', x, y)
        time.sleep(0.15)
        # Give the host one real frame between press, movement and release.
        xdo('mousedown', 1)
        time.sleep(0.08)
        result[name] = {'grab': [x, y], 'target_y': target_y}
        drag_motion(app, xdo, result[name],
                    queue_tail=name == 'drag-latest' and getattr(args, 'queue_drag_tail', False))
        if expected_last_id is None:
            time.sleep(0.4)
            after = rows(name + '-after')
        else:
            frame = observe_latest_drag(capture, decode, consecutive, expected_last_id,
                                        result[name], out / (name + '-late.png'))
            after = rows(name + '-after', frame)
        return before, after

    reap = None
    try:
        reap = adopt_fixture_helpers(result)
        log = (out / 'xvfb.log').open('w')
        logs.append(log)
        # The readiness probe briefly becomes the only X client. Keep its
        # disconnect from resetting the display while the frontend starts.
        server = subprocess.Popen(['Xvfb', '-noreset', '-displayfd', '1', '-screen', '0', '1280x900x24',
                                   '-nolisten', 'tcp'], env=env, stdout=subprocess.PIPE, stderr=log, text=True)
        processes.append(server)
        assert select.select([server.stdout], [], [], 10)[0], 'Xvfb readiness'
        number = server.stdout.readline().strip()
        assert number.isdigit(), 'Xvfb display number'
        env['DISPLAY'] = ':' + number
        # displayfd can become readable just before the X socket accepts its
        # first client. Wait for an actual connection before winit starts.
        wait_for(lambda: server.poll() is None and
                 run('xdotool', 'getdisplaygeometry', check=False).returncode == 0,
                 'Xvfb client connection', 10)
        log = (out / 'app.log').open('w')
        logs.append(log)
        command = [str(args.binary.resolve())]
        if args.app == 'aether' and args.direct:
            command += ['--working-directory', str(task_home), '--no-restore', '--execute', str(program)]
        app = subprocess.Popen(command, env=env, cwd=out, stdout=log, stderr=log)
        processes.append(app)

        def find_window():
            assert app.poll() is None, 'application exited; see app.log'
            found = run('xdotool', 'search', '--onlyvisible', '--pid', str(app.pid), check=False)
            return found.stdout.splitlines()[-1] if found.returncode == 0 and found.stdout.strip() else None

        window = wait_for(find_window, 'application window', 25)
        xdo('windowmove', window, 0, 0)
        xdo('windowsize', window, 1100, 760)
        xdo('windowfocus', '--sync', window)
        if args.app == 'aether' and not args.direct:
            # The bottom prompt only appears once the first jsh is active.
            def ready():
                pixels = np.asarray(capture().crop((300, 460, 490, 725)))
                cyan = (pixels[:, :, 1] > 147) & (pixels[:, :, 2] > 148) & (pixels[:, :, 0] < 80)
                return np.count_nonzero(cyan) > 70

            wait_for(ready, 'Aether integrated prompt', 30)
            capture('startup')
            xdo('mousemove', 568, 666)
            xdo('click', 1)
            time.sleep(.4)
            xdo('type', '--clearmodifiers', '--delay', 70, '--', 'showfixture')
            xdo('key', '--clearmodifiers', 'Return')
        else:
            ready = 'state.json' if args.direct else 'shell-ready'
            # Direct launches publish state.json only after writing the
            # entire workload. Use the same bound as the raw-TTY check
            # below, while keeping the separate shell startup bound.
            wait_for(lambda: (out / ready).exists(), 'initial child readiness',
                     90 if long_history and args.direct else 15)
            time.sleep(0.7)
            if args.app in ['ember', 'frost']:
                # Startup may show the API-chat pane while the shell is ready in
                # the background. Select the first real terminal through its
                # public tab shortcut before exercising native CLI ownership.
                xdo('key', '--clearmodifiers', 'Escape', 'ctrl+1')
                time.sleep(0.5)
            if args.app == 'ember':
                # Ember keeps its API panel selected across session shortcuts.
                # In this empty fixed-size workspace, the first terminal is the
                # sidebar row below TERMINALS (no live conversations above it).
                xdo('mousemove', 85, 352)
                time.sleep(0.2)
                xdo('mousedown', 1)
                time.sleep(0.1)
                xdo('mouseup', 1)
                time.sleep(0.3)
            capture('startup')
            if not args.direct:
                if args.session_scope:
                    xdo('type', '--clearmodifiers', '--delay', 20, '--', 'session-prelude')
                    xdo('key', '--clearmodifiers', 'Return')
                    wait_for(lambda: (out / 'shell-ready').read_text().strip() == '1',
                             'separate shell command before the active CLI')
                    time.sleep(.3)
                    capture('before-session')
                if long_history:
                    # Give the selected terminal an input/focus turn before
                    # the launch text. Clear the harmless readiness character.
                    xdo('type', '--clearmodifiers', '--delay', 100, '--', ' ')
                    xdo('key', '--clearmodifiers', 'ctrl+u')
                    time.sleep(.3)
                xdo('type', '--clearmodifiers', '--delay', 100 if long_history else 30,
                    '--', args.provider)
                xdo('key', '--clearmodifiers', 'Return')
        wait_for(lambda: (out / 'state.json').exists(), 'active raw-TTY CLI', 90 if long_history else 15)
        launch = json.loads((out / 'state.json').read_text())
        assert launch['workload'] == args.workload, 'CLI received the requested workload'
        if args.provider == 'codex':
            assert '--no-alt-screen' in launch['argv'], 'Codex launch retains main-screen history'
        else:
            assert launch['claude_classic'] == '1', 'Claude launch selects classic main-screen renderer'
        if long_history:
            # A completed PTY write can be ahead of parsing and painting.
            # Require both the ID and the unique final marker before scrolling.
            def at_edge():
                frame = capture()
                if painted_edge(frame, decode(frame), initial_lines - 1):
                    return frame

            result['write_seconds'] = launch['write_seconds']
            frame = wait_for(at_edge, 'painted final row', 30)
            result['flush_to_observed_edge_ms'] = (time.monotonic() - launch['flushed']) * 1000
            if args.app == 'aether' and args.direct and args.provider == 'codex':
                # The command tab can open the Codex summary above a short
                # live terminal. Test the original terminal, not the summary.
                # This button is in the header of our fixed 1100x760 window.
                # The first complete PTY frame can precede the summary.
                # Let the command UI settle before choosing the viewport.
                time.sleep(2)
                frame = wait_for(at_edge, 'settled command tab')
                initial_bars = decode(frame)
                if initial_bars and initial_bars[0]['y'] > 380:
                    frame.save(out / 'command-summary.png')
                    xdo('mousemove', 851, 112)
                    xdo('click', 1)
                    result['original_terminal_requested'] = True

                    def expanded():
                        current = at_edge()
                        if current is not None and decode(current)[0]['y'] < 380:
                            return current

                    frame = wait_for(expanded, 'expanded original command terminal')
                    time.sleep(.5)
                    frame = wait_for(expanded, 'settled original command terminal')
            initial = rows('initial', frame)
        else:
            time.sleep(1)
            initial = rows('initial')
        assert initial[-1]['id'] == (initial_lines - 1) % 1024, 'starts at live edge'
        if reader_test is not None:
            # A dedicated Find driver consumes its own append and input
            # checks. Ordinary reader hooks continue with the same suite.
            if reader_test.check(result, capture, decode, rows, xdo) is True:
                result['status'] = 'pass'
                return result
        before, after = sample_motion('page-up', lambda: xdo('key', '--clearmodifiers', 'Prior'))
        result['page_overlap_ids'] = page_overlap(before, after)
        assert result['page_overlap_ids'], 'page-up needs a complete marker in both views'
        read_anchor = after
        anchor = read_anchor[len(read_anchor) // 2]
        append_count = 24
        total_lines = initial_lines + append_count
        with (out / 'control').open('w') as control:
            control.write(f'append {append_count}\n')
        wait_for(lambda: json.loads((out / 'state.json').read_text())['rows'] == total_lines, 'streamed output')
        trace = []
        if long_history and getattr(args, 'trace_anchor', False):
            # Settled frames alone miss a transient change of fallback font
            # metrics. Capture without decoding or writing PNGs in the loop.
            start = time.monotonic()
            while len(trace) < 36 and time.monotonic() - start < 0.6:
                tick = time.monotonic()
                frame = capture()
                trace.append((time.monotonic() - start, frame))
                time.sleep(max(0.0, tick + 1 / 60 - time.monotonic()))
            time.sleep(max(0.0, start + 0.6 - time.monotonic()))
        else:
            time.sleep(0.6)
        appended = rows('streaming-history')
        if trace:
            # A stationary center can hide layout changes at either edge.
            # Keep the full row markers from the same capture for offline checks.
            result['append_anchor'] = []
            for t, frame in trace:
                visible = decode(frame)
                result['append_anchor'].append(dict(
                    seconds=t, row_id=anchor['id'], dy=anchor_displacement(anchor, visible),
                    rows=visible))
            for point, (_, frame) in zip(result['append_anchor'], trace):
                if point['dy'] is None or abs(point['dy']) > 1:
                    frame.save(out / 'append-anchor-failure.png')
                    raise AssertionError('new output displaced the reading anchor in an intermediate frame')
            trace.clear()
        moved = anchor_displacement(anchor, appended)
        assert moved is not None and abs(moved) <= 1, 'new output moved the reading anchor'
        pointer = appended[len(appended) // 2]
        xdo('mousemove', pointer['x'] + int(pointer['cell'] * 7), pointer['y'] + 5)
        sample_motion('wheel-up', lambda: xdo('mousedown', 4, 'mouseup', 4))
        if long_history and args.wheel_trials:
            from native_wheel_trials import measure
            result['wheel_trials'] = {}
            measure(env['DISPLAY'], args.wheel_trials, capture, decode, visible_rows,
                    report=result['wheel_trials'])
        assert result['wheel-up']['positions'] >= 4, 'wheel must paint intermediate pixel positions'
        if long_history:
            # This intentionally omits scrollbar and session-boundary checks on
            # every frontend. The result records the reduced scope explicitly.
            result['continuous_wheel'] = True
            result['status'] = 'pass'
            return result
        sample_motion('page-down', lambda: xdo('key', '--clearmodifiers', 'Next'))
        frame = capture()
        current = rows('before-drag', frame)
        _, thumb_y = scrollbar_thumb(frame, current, args.app)
        before, after = drag_scrollbar('drag-history', max(current[0]['y'] + 40, thumb_y - 100))
        assert after[0]['id'] < before[0]['id'], 'dragging scrollbar upward moved history'
        # Drag through the end of the fixed 760px window. The dock can be
        # absent on a direct launch, leaving a taller rail than the last glyph.
        latest_id = (total_lines - 1) % 1024
        _, latest = drag_scrollbar('drag-latest', 758, expected_last_id=latest_id)
        assert latest[-1]['id'] == latest_id, 'dragging scrollbar to bottom reveals latest output'
        if args.session_scope:
            _, first = drag_scrollbar('drag-session-start', 70)
            assert first[0]['id'] == 0, 'scrollbar top must be the active CLI session start'
            assert all(row['id'] < total_lines for row in first), 'old shell history leaked into session canvas'
            # At the current session's upper bound, a page and wheel must
            # remain on that same first row rather than reach shell history.
            xdo('key', '--clearmodifiers', 'Prior')
            xdo('mousemove', first[0]['x'] + 50, first[0]['y'] + 10)
            xdo('mousedown', 4, 'mouseup', 4)
            time.sleep(.5)
            at_top = rows('session-start-after-page-wheel')
            assert at_top[0]['id'] == 0, 'page/wheel and scrollbar disagree on session boundary'
            _, bottom = drag_scrollbar('return-session-latest', 758, expected_last_id=latest_id)
            assert bottom[-1]['id'] == latest_id, 'drag from session start must restore latest row'
        received = (out / 'received.bin').read_bytes() if (out / 'received.bin').exists() else b''
        result['received_hex'] = received.hex()
        assert b'\x1b[5' not in received and b'\x1b[6' not in received, 'local paging leaked into CLI input'
        if args.session_scope:
            assert b'\x1b[<64' not in received and b'\x1b[<65' not in received, 'host session wheel leaked into CLI pager'
        result['status'] = 'pass'
    except Exception as error:
        result.update(status='fail', error=str(error))
        try:
            capture('failure')
        except Exception:
            pass
        raise
    finally:
        finish_fixture(out, result, processes, logs, reap)
        print(json.dumps({key: result[key] for key in ['app', 'mode', 'status', 'error'] if key in result}))


if __name__ == '__main__':
    main()
