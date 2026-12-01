#!/usr/bin/env python3
"""Exercise tmux through a real Ember or Frost window on a private X11 display."""

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import select
import shlex
import shutil
import subprocess
import sys
import termios
import time
import tty


PASTE = 'native-字-paste'.encode()
COPY_LINE = 'TMUX-COPY-CONTROL'
BRACKETED = b'\x1b[200~' + PASTE + b'\x1b[201~'
CELL_RGB = {'outside': (182, 47, 81), 'inside': (54, 167, 85)}
CELL_ROW, CELL_COL = 3, 6


def digest(path):
    sha = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b''):
            sha.update(chunk)
    return sha.hexdigest()


def write_json(path, data):
    temporary = path.with_suffix('.tmp')
    temporary.write_text(json.dumps(data, indent=2) + '\n')
    temporary.replace(path)


def wait_for(check, description, timeout=10):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = check()
        if value:
            return value
        time.sleep(0.035)
    raise TimeoutError(description)


def osc52(text):
    return b'\x1b]52;c;' + base64.b64encode(text) + b'\x07'


def show(lane, label):
    color = ';'.join(map(str, CELL_RGB[lane]))
    return (f'\x1b[2J\x1b[H{label}\r\n{COPY_LINE}'
            f'\x1b[{CELL_ROW};{CELL_COL}H\x1b[48;2;{color}m \x1b[0m\x1b[2;1H').encode()


def fixture(root, lane, tmux):
    """Own the foreground stdin and capture only the bytes it actually receives."""
    fd = sys.stdin.fileno()
    original = termios.tcgetattr(fd)
    wire = root / f'{lane}.bin'
    request = root / f'{lane}-request.json'
    settings = [tmux, '-S', str(root / 'tmux.sock'), '-f', str(root / 'tmux.conf')]
    controls = {
        'bracket-on': b'\x1b[?2004h', 'bracket-off': b'\x1b[?2004l',
        'mouse-on': b'\x1b[?1000h\x1b[?1006h', 'mouse-off': b'\x1b[?1006l\x1b[?1000l',
        'kitty-on': b'\x1b[>1u\x1b[?u', 'kitty-off': b'\x1b[<u',
        'anchor': b'\x1b[2;1H',
    }
    try:
        tty.setraw(fd)
        os.write(1, show(lane, f'NATIVE-{lane.upper()}'))
        write_json(root / f'{lane}-owner.json', {
            'tty': os.ttyname(fd), 'term': os.environ['TERM'],
            'pgrp': os.getpgrp(), 'foreground': os.tcgetpgrp(fd),
        })
        last = 0
        with wire.open('ab', buffering=0) as observed:
            while True:
                if select.select([fd], [], [], 0.025)[0]:
                    data = os.read(fd, 65536)
                    if not data:
                        return
                    observed.write(data)
                if not request.exists():
                    continue
                item = json.loads(request.read_text())
                index, action = item['index'], item['action']
                if index == last:
                    continue
                last = index
                if action == 'exit':
                    return
                if action == 'attach':
                    termios.tcsetattr(fd, termios.TCSANOW, original)
                    result = subprocess.run([*settings, 'attach-session', '-t', 'audit'])
                    tty.setraw(fd)
                    os.write(1, show(lane, 'NATIVE-OUTSIDE-RETURN'))
                    write_json(root / f'client-{index}.json', {'exit_code': result.returncode})
                elif action == 'osc52':
                    payload = osc52(item['text'].encode())
                    if 'barrier_row' in item:
                        payload += f'\x1b[{item["barrier_row"]};1H'.encode()
                    os.write(1, payload)
                else:
                    os.write(1, controls[action])
                (root / f'{lane}-done-{index}').touch()
    finally:
        termios.tcsetattr(fd, termios.TCSANOW, original)


def run(args):
    # Imports are for the display controller only. The PTY reader uses the stdlib.
    from PIL import Image
    from Xlib import X, display

    os.umask(0o077)
    root = args.output.resolve()
    root.mkdir(mode=0o700)
    if len(os.fsencode(root / 'tmux.sock')) >= 108:
        raise ValueError('output path is too long for a private tmux socket')
    build = json.loads(args.receipt.read_text())
    record = build['binaries'][args.app]
    binary = Path(record['path']).resolve(strict=True)
    if build['status'] != 'passed' or build['project'] != args.app or digest(binary) != record['sha256']:
        raise ValueError('build receipt does not match the supplied frontend binary')
    tmux = str(args.tmux.resolve(strict=True))
    vim = shutil.which('vim')
    if not vim:
        raise ValueError('a Vim executable is required on PATH')
    env = {key: os.environ[key] for key in ('PATH', 'LANG') if key in os.environ}
    env.update(LIBGL_ALWAYS_SOFTWARE='1', LP_NUM_THREADS='2', RUST_LOG='warn',
               WINIT_UNIX_BACKEND='x11', GDK_BACKEND='x11')
    if args.vulkan_icd:
        env.update(ICED_BACKEND='wgpu', WGPU_BACKEND='vulkan',
                   VK_ICD_FILENAMES=str(args.vulkan_icd.resolve(strict=True)))
    for key in ('HOME', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME',
                'XDG_STATE_HOME', 'XDG_RUNTIME_DIR'):
        path = root / key
        path.mkdir(mode=0o700)
        env[key] = str(path)
    config = Path(env['XDG_CONFIG_HOME']) / args.app
    config.mkdir()
    self_command = [sys.executable, str(Path(__file__).resolve()), '--fixture', str(root)]
    inner = shlex.join([*self_command, 'inside', tmux])
    shell = root / 'fixture-shell'
    shell.write_text('#!/bin/sh\nexec ' + shlex.join([*self_command, 'outside', tmux]) + '\n')
    shell.chmod(0o700)
    clipboard_write = ('osc52_clipboard_write' if args.app == 'ember'
                       else 'allow_remote_clipboard_write')
    (config / 'config.toml').write_text(
        f'shell={json.dumps(str(shell))}\nterminal_mode="normal"\n'
        f'{clipboard_write}=true\nrestore_session=false\neva_companion_enabled=false\n'
        'click_moves_cursor=false\n')
    (root / 'tmux.conf').write_text(
        'set -g default-terminal tmux-256color\nset -g default-shell /bin/sh\n'
        "set -as terminal-features ',xterm-256color:RGB:clipboard'\n"
        'set -g status off\nset -g mouse on\nset -g escape-time 10\n'
        'set -g set-clipboard off\nsetw -g mode-keys vi\nsetw -g alternate-screen on\n')
    wm_config = root / 'openbox.xml'
    wm_config.write_text('<openbox_config xmlns="http://openbox.org/3.4/rc">'
                         '<focus><focusNew>yes</focusNew></focus><mouse/><keyboard/>'
                         '</openbox_config>')
    control = [tmux, '-S', str(root / 'tmux.sock'), '-f', str(root / 'tmux.conf')]
    children = []
    indices = {'outside': 0, 'inside': 0}
    report = {'status': 'failed', 'build': build, 'checks': [],
              'configuration': {'display': 'X11 Xvfb 1280x900x24', 'scale': 1,
                                'vulkan_icd': env.get('VK_ICD_FILENAMES')}}

    def check_output(*argv, **options):
        return subprocess.check_output(argv, env=env, timeout=8, **options)

    def spawn(label, argv, **options):
        with (root / f'{label}.log').open('wb') as log:
            child = subprocess.Popen(argv, env=env, stderr=log, **options)
        children.append(child)
        return child

    def xdo(*argv):
        return check_output('xdotool', *map(str, argv))

    def tm(*argv):
        return check_output(*control, *argv)

    def check(name, expected, actual):
        report['checks'].append({'name': name, 'expected': expected, 'actual': actual,
                                 'pass': expected == actual})
        if expected != actual:
            raise AssertionError(f'{name}: expected {expected!r}, got {actual!r}')

    def emit(lane, action, sync=True, **details):
        indices[lane] += 1
        index = indices[lane]
        write_json(root / f'{lane}-request.json', {'index': index, 'action': action, **details})
        if sync:
            wait_for((root / f'{lane}-done-{index}').exists, f'{lane} processed {action}')
        return index

    def wire(lane):
        path = root / f'{lane}.bin'
        return path.read_bytes() if path.exists() else b''

    def wire_check(lane, name, expected, action):
        offset = len(wire(lane))
        action()
        try:
            wait_for(lambda: len(wire(lane)) >= offset + len(expected), name)
            time.sleep(0.12)
        except TimeoutError:
            pass
        check(name, expected.hex(), wire(lane)[offset:].hex())

    def inner_osc52(mode, data, row):
        tm('set-option', '-g', 'set-clipboard', mode)
        emit('inside', 'osc52', text=data, barrier_row=row)
        wait_for(lambda: tm('display-message', '-p', '#{cursor_y}').strip() == str(row - 1).encode(),
                 f'tmux processed {mode} OSC52 output')

    def clipboard_set(data):
        subprocess.run(['xclip', '-selection', 'clipboard', '-i'], input=data,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                       env=env, timeout=5, check=True)

    def clipboard_get():
        return check_output('xclip', '-selection', 'clipboard', '-o')

    def screenshot():
        surface = connection.screen().root
        geometry = surface.get_geometry()
        image = surface.get_image(0, 0, geometry.width, geometry.height, X.ZPixmap, 0xffffffff)
        return Image.frombytes('RGB', (geometry.width, geometry.height), image.data, 'raw', 'BGRX')

    def cell_point(lane):
        image = screenshot()
        color = CELL_RGB[lane]
        mask = Image.eval(image.getchannel('R'), lambda v: 255 if v == color[0] else 0)
        bounds = mask.getbbox()
        if not bounds:
            return None
        points = [(x, y) for y in range(bounds[1], bounds[3]) for x in range(bounds[0], bounds[2])
                  if image.getpixel((x, y)) == color]
        if len(points) < 20:
            return None
        return (min(x for x, _ in points) + max(x for x, _ in points)) // 2, (
            min(y for _, y in points) + max(y for _, y in points)) // 2

    try:
        report['tmux'] = check_output(tmux, '-V', text=True).strip()
        report['vim'] = check_output(vim, '--version', text=True).splitlines()[0]
        report['vim_sha256'] = digest(Path(vim))
        server = spawn('xvfb', ['Xvfb', '-displayfd', '1', '-screen', '0', '1280x900x24',
                                '-nolisten', 'tcp'], stdout=subprocess.PIPE, text=True)
        if not select.select([server.stdout], [], [], 10)[0]:
            raise TimeoutError('private Xvfb readiness')
        display_number = server.stdout.readline().strip()
        if not display_number.isdecimal():
            raise RuntimeError('Xvfb did not assign a private display')
        env['DISPLAY'] = ':' + display_number
        spawn('openbox', ['openbox', '--sm-disable', '--config-file', str(wm_config)],
              stdout=subprocess.DEVNULL)
        process = spawn(args.app, [str(binary)], stdout=subprocess.DEVNULL)

        def app_window():
            found = subprocess.run(['xdotool', 'search', '--onlyvisible', '--pid', str(process.pid)],
                                   env=env, capture_output=True, text=True, timeout=3)
            return next(iter(found.stdout.splitlines()), None)

        window = wait_for(app_window, 'frontend window')
        xdo('windowactivate', '--sync', window)
        connection = display.Display(env['DISPLAY'])
        for lane in ('outside', 'inside'):
            if lane == 'inside':
                tm('new-session', '-d', '-s', 'audit', inner)
                server_pid = tm('display-message', '-p', '#{pid}').strip().decode()
                report['tmux_sha256'] = digest(Path(f'/proc/{server_pid}/exe'))
                first_attach = emit('outside', 'attach', sync=False)
                wait_for(lambda: tm('list-clients').strip(), 'tmux attached via frontend PTY')
            owner_path = root / f'{lane}-owner.json'
            wait_for(owner_path.exists, f'{lane} PTY process')
            owner = json.loads(owner_path.read_text())
            check(f'{lane} foreground process group', owner['pgrp'], owner['foreground'])
            report[f'{lane}_owner'] = owner
            check(f'{lane} TERM', 'xterm-256color' if lane == 'outside' else 'tmux-256color',
                  owner['term'])
            (root / f'{lane}-terminfo.txt').write_bytes(check_output('infocmp', '-x', owner['term']))
            wait_for(lambda: cell_point(lane), f'{lane} painted target cell')
            screenshot().save(root / f'{lane}-visible.png')
            wire_check(lane, f'{lane} physical keys', b'a\x1b[A',
                       lambda: xdo('key', '--clearmodifiers', 'a', 'Up'))
            if lane == 'outside':
                wire_check(lane, 'outside Kitty flag query', b'\x1b[?1u',
                           lambda: emit(lane, 'kitty-on'))
                wire_check(lane, 'outside Kitty modified key', b'\x1b[97;5u',
                           lambda: xdo('key', '--clearmodifiers', 'ctrl+a'))
                emit(lane, 'kitty-off')
            else:
                wire_check(lane, 'inside legacy modified key', b'\x01',
                           lambda: xdo('key', '--clearmodifiers', 'ctrl+a'))
            clipboard_set(PASTE)
            emit(lane, 'bracket-on')
            time.sleep(0.2)
            wire_check(lane, f'{lane} bracketed native clipboard paste', BRACKETED,
                       lambda: xdo('key', '--clearmodifiers', 'ctrl+shift+v'))
            emit(lane, 'bracket-off')
            time.sleep(0.2)
            wire_check(lane, f'{lane} plain native clipboard paste', PASTE,
                       lambda: xdo('key', '--clearmodifiers', 'ctrl+shift+v'))
            emit(lane, 'mouse-on')
            time.sleep(0.2)
            x, y = wait_for(lambda: cell_point(lane), f'{lane} mouse target pixels')
            report[f'{lane}_mouse_pixel'] = [x, y]
            expected = f'\x1b[<0;{CELL_COL};{CELL_ROW}M\x1b[<0;{CELL_COL};{CELL_ROW}m'.encode()
            wire_check(lane, f'{lane} translated SGR mouse', expected,
                       lambda: xdo('mousemove', x, y, 'click', '1'))
            emit(lane, 'mouse-off')
            if lane == 'outside':
                emit(lane, 'osc52', text='outside-osc52')
                wait_for(lambda: clipboard_get() == b'outside-osc52', 'outside OSC52 clipboard write')
                check('outside OSC52 clipboard write', 'outside-osc52', clipboard_get().decode())

        check('running frontend digest', record['sha256'], digest(Path(f'/proc/{process.pid}/exe')))
        clipboard_set(b'private-clipboard-sentinel')
        for row, mode in enumerate(('off', 'external'), start=4):
            inner_osc52(mode, f'denied-{mode}', row)
            check(f'tmux {mode} app OSC52 creates no buffer', '', tm('list-buffers').decode())
            check(f'tmux {mode} app OSC52 preserves native clipboard',
                  'private-clipboard-sentinel', clipboard_get().decode())
        inner_osc52('on', 'tmux-osc52', 6)
        wait_for(lambda: clipboard_get() == b'tmux-osc52', 'tmux app OSC52 clipboard write')
        check('tmux on app OSC52 clipboard', 'tmux-osc52', clipboard_get().decode())
        check('tmux on app OSC52 buffer', 'tmux-osc52', tm('save-buffer', '-').decode())

        emit('inside', 'anchor')
        wait_for(lambda: tm('display-message', '-p', '#{cursor_y}').strip() == b'1', 'copy source row')
        xdo('key', '--clearmodifiers', 'ctrl+b', 'bracketleft')
        wait_for(lambda: tm('display-message', '-p', '#{pane_in_mode}').strip() == b'1', 'native copy mode')
        xdo('key', '--clearmodifiers', 'space', 'dollar', 'Return')
        wait_for(lambda: tm('display-message', '-p', '#{pane_in_mode}').strip() == b'0', 'copy mode exits')
        copied_line = COPY_LINE + '\n'
        check('tmux native copy mode selection', copied_line, tm('save-buffer', '-').decode())
        wait_for(lambda: clipboard_get() == copied_line.encode(), 'copy-mode native clipboard')
        check('tmux native copy updates host clipboard', copied_line, clipboard_get().decode())

        pane = tm('display-message', '-p', '#{pane_id}').strip()
        xdo('key', '--clearmodifiers', 'ctrl+b', 'quotedbl')
        wait_for(lambda: len(tm('list-panes').splitlines()) == 2, 'native tmux split')
        sibling = tm('display-message', '-p', '#{pane_id}').strip()
        if sibling == pane:
            raise AssertionError('split did not activate the sibling')
        document = root / 'vim-document.txt'
        document.write_text('original-界\n')
        xdo('type', '--clearmodifiers', shlex.join([vim, '-Nu', 'NONE', '-n', '-i', 'NONE', str(document)]))
        xdo('key', 'Return')
        wait_for(lambda: tm('display-message', '-p', '#{alternate_on}').strip() == b'1', 'Vim tmux alternate screen')
        xdo('key', 'i')
        xdo('type', 'EDIT-')
        xdo('key', 'Escape')
        xdo('type', ':wq')
        xdo('key', 'Return')
        wait_for(lambda: tm('display-message', '-p', '#{alternate_on}').strip() == b'0', 'Vim returns to primary')
        check('Vim saved exact bytes', 'EDIT-original-界\n', document.read_text())
        xdo('key', '--clearmodifiers', 'ctrl+b', 'o')
        wait_for(lambda: tm('display-message', '-p', '#{pane_id}').strip() == pane, 'native sibling focus returns')
        (root / 'before-detach-pane.txt').write_bytes(tm('capture-pane', '-p', '-t', pane.decode()))
        xdo('key', '--clearmodifiers', 'ctrl+b', 'd')
        wait_for((root / f'outside-done-{first_attach}').exists, 'first tmux client returns')
        check('tmux client detach', b''.hex(), tm('list-clients').hex())
        emit('outside', 'attach', sync=False)
        wait_for(lambda: tm('list-clients').strip(), 'native tmux reattach')
        check('tmux reattaches to the same pane', pane.decode(), tm('display-message', '-p', '#{pane_id}').strip().decode())
        check('tmux retains both panes', 2, len(tm('list-panes').splitlines()))
        restored = tm('capture-pane', '-p', '-t', pane.decode())
        (root / 'after-reattach-pane.txt').write_bytes(restored)
        check('tmux restores pane contents', digest(root / 'before-detach-pane.txt'),
              digest(root / 'after-reattach-pane.txt'))
        wait_for(lambda: cell_point('inside'), 'reattach paints the original pane')
        wire_check('inside', 'reattached native key reaches original pane', b'z',
                   lambda: xdo('key', '--clearmodifiers', 'z'))
        screenshot().save(root / 'reattached.png')
        report['status'] = 'passed'
    except Exception as error:
        report['error'] = repr(error)
        if 'connection' in locals():
            screenshot().save(root / 'failure.png')
        raise
    finally:
        try:
            subprocess.run([*control, 'kill-server'], env=env, timeout=5, capture_output=True)
        finally:
            for child in reversed(children):
                if child.poll() is None:
                    child.terminate()
                    try:
                        child.wait(timeout=4)
                    except subprocess.TimeoutExpired:
                        child.kill()
                        child.wait(timeout=4)
            write_json(root / 'report.json', report)


if __name__ == '__main__':
    if len(sys.argv) == 5 and sys.argv[1] == '--fixture':
        fixture(Path(sys.argv[2]), sys.argv[3], sys.argv[4])
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument('app', choices=('ember', 'frost'))
        parser.add_argument('receipt', type=Path)
        parser.add_argument('output', type=Path)
        parser.add_argument('--tmux', type=Path, required=True)
        parser.add_argument('--vulkan-icd', type=Path)
        run(parser.parse_args())
