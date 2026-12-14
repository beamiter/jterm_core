#!/usr/bin/env python3
"""Check native double-click selection and word dragging in a private X11 session.

Requires Python 3.11+, Xvfb, Openbox, xdotool, xclip and ImageMagick. Integrated
Aether presentations also require jsh in PATH. This exercises a live foreground
PTY, with exact clipboard bytes and screenshots. Finished output cards, physical
devices, auto-scroll and Wayland require separate checks.
"""
import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import shlex
import signal
import statistics
import subprocess
import sys
import tempfile
import time

from native_keyboard import PRESENTATIONS, digest, private_x11, wait_for

APPS = ('aether', 'anvil', 'forge', 'ember', 'frost')
CASES = (
    ('path', '  src/main.rs:42, end', 6, 'src/main.rs:42'),
    ('url', '  (https://example.test/a?q=one&lang=zh#part).', 14,
     'https://example.test/a?q=one&lang=zh#part'),
    ('flag', '  --flag=value next', 5, '--flag=value'),
    ('dotfile', '  .gitignore next', 6, '.gitignore'),
    ('cjk-tail', '  目录/文件.rs next', 3, '目录/文件.rs'),
    ('wide-neighbor', '😀src/main.rs:42🧪', 6, 'src/main.rs:42'),
    ('punctuation', 'word),next', 4, ')'),
    ('word', 'alpha beta gamma delta', 7, 'beta'),
)
SENTINEL = b'unchanged clipboard sentinel'
FIXTURE = r'''
import fcntl
import json
import os
from pathlib import Path
import select
import signal
import struct
import tty

root = Path(__file__).parent
tty.setraw(0)
lines = __LINES__

def render(*_):
    rows, cols, _, _ = struct.unpack('HHHH', fcntl.ioctl(0, 0x5413, b'\0' * 8))
    marker = '\x1b[38;2;255;0;255m' + 'M ' * 32 + '\x1b[0m\r\n'
    # Let the terminal wrap the path itself. A wide glyph leaves exactly
    # one synthetic margin cell in the second test. The third has a real
    # printed space in the same position, which must separate the words.
    wrapped = ' ' * (cols - 8) + 'src/lib/main.rs:42'
    wide = ' ' * (cols - 5) + 'src/目录/文件.rs'
    spaced = ' ' * (cols - 5) + 'src/ 目录/文件.rs'
    output = ('\x1b[?25l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l'
              '\x1b[2J\x1b[H' + marker * 3 +
              '\r\n'.join([*lines, wrapped, wide, spaced, marker.rstrip('\r\n')]))
    os.write(1, output.encode())
    (root / 'ready.json').write_text(json.dumps(dict(pid=os.getpid(), rows=rows, cols=cols)))

signal.signal(signal.SIGWINCH, render)
render()
while True:
    if select.select([0], [], [], .1)[0] and not os.read(0, 4096):
        break
'''


def stop(process):
    try:
        os.killpg(process.pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    try:
        process.wait(timeout=3)
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        process.wait(timeout=3)


def stop_fixture(pid):
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        pass


def bands(values, gap=1):
    groups = []
    for value in values:
        if groups and value - groups[-1][-1] <= gap:
            groups[-1].append(value)
        else:
            groups.append([value])
    return groups


def geometry(path):
    """Locate colored calibration rows in the actual native pixels."""
    width, height = map(int, subprocess.check_output(
        ['identify', '-format', '%w %h', path], text=True, timeout=10).split())
    pixels = subprocess.check_output(['convert', path, '-depth', '8', 'RGB:-'], timeout=10)
    if len(pixels) != width * height * 3:
        raise AssertionError('unexpected screenshot format')

    def magenta(x, y):
        offset = (y * width + x) * 3
        return pixels[offset] > 180 and pixels[offset + 1] < 85 and pixels[offset + 2] > 180

    rows = bands(y for y in range(height) if sum(magenta(x, y) for x in range(width)) > 20)
    if len(rows) not in (3, 4):
        raise AssertionError('expected leading markers and the final calibration row')
    # Spacing the glyphs separates neighboring characters even when a small
    # antialiased M has multiple disconnected strokes in its pixel columns.
    columns = bands((x for x in range(width) if sum(magenta(x, y) for y in rows[0]) > 1), gap=3)
    if len(columns) != 32:
        raise AssertionError('expected 32 calibration glyphs')
    centers = [statistics.mean(group) for group in columns]
    # Fit all markers instead of rounding the first cell interval. At a
    # fractional row height even a one-pixel bias can miss the last word.
    cell_width = (centers[-1] - centers[0]) / (2 * (len(centers) - 1))
    # A transcript host can clip the first physical row beneath its header.
    # The last marker follows three two-row paths. Measuring across the whole
    # fixture keeps fractional row advances accurate even at the last click.
    hidden_rows = 4 - len(rows)
    last_marker = 3 + len(CASES) + 3 * 2
    cell_height = (statistics.mean(rows[-1]) - statistics.mean(rows[0])) / (last_marker - hidden_rows)
    if abs(statistics.mean(rows[-2]) - statistics.mean(rows[-3]) - cell_height) > 2:
        raise AssertionError('terminal wrapping disagrees with marker spacing')
    return dict(x=statistics.median(center - 2 * i * cell_width for i, center in enumerate(centers)),
                y=statistics.mean(rows[0]) - hidden_rows * cell_height, cell_width=cell_width,
                cell_height=cell_height, hidden_marker_rows=hidden_rows)


def exercise(args, root, state, report, cleanup):
    env = dict(PATH=os.environ['PATH'], LANG='C.UTF-8', SHELL='/bin/sh',
               GDK_BACKEND='x11', WINIT_UNIX_BACKEND='x11', GSK_RENDERER='cairo',
               ICED_BACKEND='tiny-skia', LIBGL_ALWAYS_SOFTWARE='1', LP_NUM_THREADS='2',
               GTK_A11Y='none', GSETTINGS_BACKEND='memory', GIO_USE_VFS='local',
               JTERM_WORKSPACE_STATE_DIR=str(state / 'workspace'))
    for name in ('HOME', 'XDG_CONFIG_HOME', 'XDG_STATE_HOME', 'XDG_DATA_HOME',
                 'XDG_CACHE_HOME', 'XDG_RUNTIME_DIR'):
        directory = (state if name == 'XDG_RUNTIME_DIR' else root) / name
        directory.mkdir(mode=0o700)
        env[name] = str(directory)

    # A terminal link must not hand a double-click to an external application.
    # Capture both command launchers and GIO's default URI desktop handlers.
    launch_log = root / 'uri-launches.jsonl'
    private_bin = root / 'bin'
    private_bin.mkdir()
    launcher = private_bin / 'selection-test-browser'
    launcher.write_text('#!' + sys.executable + '\nimport json,os,sys\n'
                        'with open(os.environ["WORD_SELECTION_URI_LOG"], "a") as stream:\n'
                        '    stream.write(json.dumps(sys.argv) + "\\n")\n')
    launcher.chmod(0o700)
    for name in ('xdg-open', 'gio', 'sensible-browser', 'x-www-browser',
                 'firefox', 'chromium', 'google-chrome'):
        (private_bin / name).symlink_to(launcher.name)
    env.update(PATH=str(private_bin) + os.pathsep + env['PATH'], BROWSER=str(launcher),
               WORD_SELECTION_URI_LOG=str(launch_log))
    applications = Path(env['XDG_DATA_HOME']) / 'applications'
    applications.mkdir()
    (applications / 'selection-test-browser.desktop').write_text(
        '[Desktop Entry]\nType=Application\nName=Selection test browser\n'
        f'Exec="{launcher}" %u\nNoDisplay=true\nTerminal=false\n'
        'MimeType=x-scheme-handler/http;x-scheme-handler/https;\n')
    associations = ('[Default Applications]\nx-scheme-handler/http=selection-test-browser.desktop\n'
                    'x-scheme-handler/https=selection-test-browser.desktop\n')
    (applications / 'mimeapps.list').write_text(associations)
    (Path(env['XDG_CONFIG_HOME']) / 'mimeapps.list').write_text(associations)

    def spawn(name, command, **options):
        log = cleanup.enter_context((root / (name + '.log')).open('wb'))
        options.setdefault('stdout', log)
        process = subprocess.Popen(command, env=env, cwd=env['HOME'], stderr=log,
                                   start_new_session=True, **options)
        cleanup.callback(stop, process)
        return process

    def save():
        (root / 'report.json').write_text(json.dumps(report, indent=2, ensure_ascii=False) + '\n')

    payload = root / 'fixture.py'
    payload.write_text(FIXTURE.replace('__LINES__', repr([row[1] for row in CASES])))
    fixture = root / 'fixture-shell'
    fixture.write_text('#!/bin/sh\nexec ' + shlex.join([sys.executable, str(payload)]) + '\n')
    fixture.chmod(0o700)
    config = Path(env['XDG_CONFIG_HOME']) / args.app
    config.mkdir()
    settings = (f'shell={json.dumps(str(fixture))}\nterminal_mode="{args.mode}"\n'
                'agent_workspace_enabled=false\n'
                'eva_companion_enabled=false\nascii_organism_enabled=false\n')
    if args.app in ('ember', 'frost'):
        settings += 'restore_session=false\n'
    if args.app == 'ember':
        settings += 'app_renderer="glow"\n'
    (config / 'config.toml').write_text(settings)
    if args.app == 'aether':
        helper = args.binary.with_name('aether-terminal-host')
        env.update(AETHER_AGENT_WORKSPACE='0', WEBKIT_DISABLE_DMABUF_RENDERER='1',
                   AETHER_SSH_TERMINAL_HELPER=str(helper))
        if args.mode != 'shell':
            env['AETHER_STARTUP'] = args.mode

    xdo = private_x11(env, spawn, '1440x1000x24')
    wm = spawn('wm', ['openbox'])
    wait_for(wm, 'Openbox readiness', lambda: '_NET_SUPPORTING_WM_CHECK(WINDOW)' in
             subprocess.check_output(['xprop', '-root', '_NET_SUPPORTING_WM_CHECK'],
                                     env=env, text=True, timeout=5))
    host = spawn('host', [args.binary, '--jterm-session-host'])
    wait_for(host, 'private workspace host', (state / 'workspace/run/host.sock').is_socket)
    command = [args.binary]
    if args.app in ('anvil', 'forge'):
        command += ['--no-restore', '--mode', args.mode, '--execute', fixture]
    elif args.app == 'aether':
        command += (['--no-restore', '--execute', fixture] if args.mode == 'shell' else
                    ['--no-restore', '--mode', args.mode])
    app = spawn('app', command)
    windows = wait_for(app, 'mapped window', lambda: xdo(
        'search', '--onlyvisible', '--pid', str(app.pid), check=False), timeout=30)
    window = windows.splitlines()[-1]
    xdo('windowsize', window, '1320', '800', 'windowactivate', '--sync', window)
    time.sleep(2)
    if args.app == 'aether' and args.mode != 'shell':
        xdo('type', '--clearmodifiers', '--delay', '12', shlex.quote(str(fixture)))
        xdo('key', '--clearmodifiers', 'Return')
    ready = wait_for(app, 'foreground fixture', lambda: json.loads((root / 'ready.json').read_text())
                     if (root / 'ready.json').exists() else None)
    cleanup.callback(stop_fixture, ready['pid'])
    os.kill(ready['pid'], signal.SIGWINCH)
    time.sleep(.5)

    def screenshot(label):
        path = root / (label + '.png')
        subprocess.run(['import', '-window', window, path], env=env, check=True, timeout=10)
        return path

    calibration = geometry(screenshot('ready'))
    report['geometry'] = calibration
    report['pty'] = ready

    def point(row, column):
        return (round(calibration['x'] + column * calibration['cell_width']),
                round(calibration['y'] + row * calibration['cell_height']))

    def clipboard():
        return subprocess.run(['xclip', '-selection', 'clipboard', '-o'], env=env,
                              capture_output=True, timeout=5)

    def seed(label):
        marker = SENTINEL + b'/' + label.encode()
        # Keep this exact owner alive until the application takes over. A
        # single-use marker can be consumed by a clipboard manager or by the
        # test itself before an asynchronous copy has been published.
        owner = spawn('clipboard-' + label, ['xclip', '-quiet', '-selection', 'clipboard'],
                      stdin=subprocess.PIPE)
        owner.stdin.write(marker)
        owner.stdin.close()
        wait_for(app, f'{label} marker ownership', lambda: clipboard().stdout == marker, timeout=4)
        return owner

    def capture(label, expected, owner):
        xdo('key', '--clearmodifiers', 'ctrl+shift+c')
        wait_for(app, f'{label} clipboard handoff', lambda: owner.poll() is not None, timeout=4)
        result = clipboard()
        result.check_returncode()
        actual = result.stdout.decode()
        launches = []
        if launch_log.exists():
            launches = [json.loads(line) for line in launch_log.read_text().splitlines()]
        previous = sum(len(case.get('uri_launches', [])) for case in report['cases'])
        launches = launches[previous:]
        report['cases'].append(dict(id=label, expected=expected, actual=actual,
                                    uri_launches=launches,
                                    status='passed' if actual == expected and not launches else 'failed'))
        screenshot(label)
        save()
        time.sleep(.4)

    base = 3 + len(CASES)
    columns = ready['cols']
    clicks = [(row, label, column, expected)
              for row, (label, _, column, expected) in enumerate(CASES, 3)]
    clicks += [
        (base, 'wrap-first', columns - 6, 'src/lib/main.rs:42'),
        (base + 1, 'wrap-second', 3, 'src/lib/main.rs:42'),
        (base + 3, 'wrap-wide-gap', 1, 'src/目录/文件.rs'),
        (base + 5, 'wrap-written-space', 1, '目录/文件.rs'),
    ]
    for row, label, column, expected in clicks:
        owner = seed(label)
        xdo('mousemove', '--window', window, *map(str, point(row, column)),
            'click', '--repeat', '2', '--delay', '80', '1')
        time.sleep(.35)
        capture(label, expected, owner)
    words = len(CASES) + 2
    for label, first, last, expected in (
        ('word-drag-forward', (words, 7), (words, 13), 'beta gamma'),
        ('word-drag-backward', (words, 13), (words, 7), 'beta gamma'),
        ('word-drag-wrap', (base + 4, columns - 4), (base + 5, 2), 'src/ 目录/文件.rs'),
    ):
        owner = seed(label)
        x, y = point(*first)
        target, target_y = point(*last)
        xdo('mousemove', '--window', window, str(x), str(y), 'click', '1')
        time.sleep(.08)
        xdo('mousedown', '1')
        time.sleep(.1)
        for step in range(1, 7):
            xdo('mousemove', '--window', window, str(round(x + (target - x) * step / 6)),
                str(round(y + (target_y - y) * step / 6)))
            time.sleep(.035)
        xdo('mouseup', '1')
        time.sleep(.25)
        capture(label, expected, owner)
    report['status'] = 'passed' if all(case['status'] == 'passed' for case in report['cases']) else 'failed'
    save()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('app', choices=APPS)
    parser.add_argument('binary', type=Path)
    parser.add_argument('output', type=Path, help='fresh evidence directory')
    parser.add_argument('--mode', choices=PRESENTATIONS, default='shell')
    args = parser.parse_args()
    args.binary = args.binary.resolve(strict=True)
    root = args.output.resolve()
    os.umask(0o077)
    root.mkdir(mode=0o700, parents=True, exist_ok=False)
    report = dict(app=args.app, mode=args.mode, status='failed', cases=[],
                  binary_sha256=digest(args.binary), driver_sha256=digest(Path(__file__)),
                  keyboard_driver_sha256=digest(Path(__file__).with_name('native_keyboard.py')),
                  display='private Xvfb', scope='live foreground PTY selection and word dragging')
    try:
        with tempfile.TemporaryDirectory(prefix='jtword-') as state, ExitStack() as cleanup:
            exercise(args, root, Path(state), report, cleanup)
    except Exception as error:
        report.update(status='failed', error=str(error))
    (root / 'report.json').write_text(json.dumps(report, indent=2, ensure_ascii=False) + '\n')
    print(json.dumps(report, ensure_ascii=False))
    return 0 if report['status'] == 'passed' else 1


if __name__ == '__main__':
    sys.exit(main())
