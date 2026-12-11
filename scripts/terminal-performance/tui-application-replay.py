#!/usr/bin/env python3
"""Capture real scripted Vim PTY output through VTE, retaining live checkpoints."""
import argparse
import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pty
import re
import select
import signal
import struct
import subprocess
import sys
import termios
import time
import tty

PRIVATE_CPR = re.compile(rb'\x1b\[\?(\d+);(\d+);(\d+)R')
ALT_REPORT = re.compile(rb'\x1b\[\?1049;([0-4])\$y')
LABELS = ['initial', 'edited-line', 'search-scroll', 'wide-cursor', 'horizontal-scroll',
          'wrapped-long-line', 'highlighted-home', 'vertical-split', 'restored-window']


def write_all(fd, data):
    while data:
        written = os.write(fd, data)
        if written <= 0:
            raise RuntimeError('PTY write made no progress')
        data = data[written:]


def prepare(root):
    root.mkdir(parents=True, exist_ok=False)
    lines = [f'row{number:04} TUI-WITNESS 界 e\u0301 🙂 editor content {number * 17:05}' for number in range(300)]
    (root / 'input.txt').write_text('\n'.join(lines) + '\n')
    lines[11] = 'row0011 UPDATED 界 e\u0301 🙂 scripted edit'
    lines[95] = 'row0095 LONG ' + '界e\u0301 ' * 80
    (root / 'expected.txt').write_text('\n'.join(lines) + '\n')
    updates = '''for tick in range(1, 120)
call setline(12, printf('row0011 LIVE %03d 界 é 🙂 scripted edit', tick))
call cursor(12, 1)
let &statusline = printf('TUI-WITNESS update%03d %%l:%%c %%m', tick)
redraw
sleep 2m
endfor
set statusline=TUI-WITNESS\ %l:%c\ %m
'''
    commands = [
        'normal! gg0',
        updates + "call setline(12, 'row0011 UPDATED 界 é 🙂 scripted edit')\ncall cursor(12, 1)",
        "let @/ = 'row0080\\|界'\nset hlsearch\ncall cursor(81, 1)\nnormal! zt",
        "call cursor(96, match(getline(96), '界') + 1)\nnormal! l",
        "call setline(96, 'row0095 LONG ' . repeat('界é ', 80))\nset nowrap\ncall cursor(96, 1)\nnormal! 100zl",
        'set wrap\nnormal! 0zt',
        'normal! gg0\nset cursorline cursorcolumn',
        'vsplit\nwincmd w\ncall cursor(150, 1)\nnormal! zt',
        'only\nset nocursorline nocursorcolumn\nnormal! gg0',
    ]
    script = ["set encoding=utf-8 nomodeline noswapfile", "set number laststatus=2",
              "set statusline=TUI-WITNESS\\ %l:%c\\ %m", "set mouse= belloff=all",
              "set guicursor=a:block-blinkon0", "set nowrap", "syntax off"]
    for step, command in enumerate(commands, 1):
        script += [command, 'redraw!', f"call writefile(['{LABELS[step-1]}'], '{root}/request-{step}')",
                   f"while !filereadable('{root}/ack-{step}')", 'sleep 10m', 'endwhile']
    script += ['write!', 'qa!']
    (root / 'driver.vim').write_text('\n'.join(script) + '\n')


def capture(root, vim):
    geometry = os.get_terminal_size(0)
    if tuple(geometry) != (120, 40):
        raise ValueError(f'capture requires 120x40, received {tuple(geometry)}')
    settings = termios.tcgetattr(0)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(root)
        fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
        environment = {'HOME': str(root / 'home'), 'PATH': os.defpath, 'TERM': 'xterm-256color',
                       'LC_ALL': 'C.UTF-8', 'LANG': 'C.UTF-8'}
        for key in ['VIMRUNTIME', 'VTE_VERSION', 'COLORTERM']:
            if os.environ.get(key):
                environment[key] = os.environ[key]
        os.execve(vim, [vim, '-Nu', 'NONE', '-n', '-i', 'NONE', '-N',
                       '-S', str(root / 'driver.vim'), str(root / 'input.txt')], environment)
    reaped = False
    output = bytearray()
    pending = None
    step = 1
    last_output = time.monotonic()
    deadline = time.monotonic() + 35
    try:
        tty.setraw(0)
        with (root / 'output.bin').open('xb') as recording, (root / 'replies.bin').open('xb') as replies:
            while time.monotonic() < deadline:
                ready, _, _ = select.select([master, 0], [], [], .02)
                if master in ready:
                    try:
                        part = os.read(master, 65536)
                    except OSError as error:
                        if error.errno != errno.EIO:
                            raise
                        break
                    if not part:
                        break
                    output.extend(part)
                    if b'\x1b[?6n' in output or b'\x1b[?1049$p' in output:
                        raise ValueError('application uses the reserved checkpoint query namespace')
                    recording.write(part)
                    recording.flush()
                    write_all(1, part)
                    last_output = time.monotonic()
                    if pending is not None:
                        pending['changed'] = True
                if 0 in ready:
                    part = os.read(0, 4096)
                    if not part:
                        raise RuntimeError('VTE input channel closed')
                    replies.write(part)
                    replies.flush()
                    if pending is None:
                        write_all(master, part)
                    else:
                        pending['reply'].extend(part)
                        cpr = PRIVATE_CPR.search(pending['reply'])
                        mode = ALT_REPORT.search(pending['reply'])
                        if cpr and mode:
                            remaining = PRIVATE_CPR.sub(b'', pending['reply'])
                            remaining = ALT_REPORT.sub(b'', remaining)
                            if remaining:
                                write_all(master, remaining)
                                pending['changed'] = True
                            if not pending['changed']:
                                row, col, page = map(int, cpr.groups())
                                if page != 1 or int(mode[1]) != 1:
                                    raise ValueError('checkpoint must be a live alternate-screen editor')
                                observation = {'step': step, 'label': LABELS[step-1], 'offset': len(output),
                                               'cursor0': [row-1, col-1], 'page': page,
                                               'alternate_mode': 1, 'cpr_hex': cpr[0].hex(),
                                               'mode_report_hex': mode[0].hex(),
                                               'prefix_sha256': hashlib.sha256(output).hexdigest()}
                                (root / f'checkpoint-{step}.json').write_text(json.dumps(observation, indent=2) + '\n')
                                step += 1
                            pending = None
                if (step <= len(LABELS) and (root / f'request-{step}').exists()
                        and not (root / f'checkpoint-{step}.json').exists()
                        and pending is None and time.monotonic() - last_output > .15):
                    pending = {'reply': bytearray(), 'changed': False}
                    write_all(1, b'\x1b[?6n\x1b[?1049$p')
            else:
                raise TimeoutError('Vim capture did not finish')
        _, status = os.waitpid(pid, 0)
        reaped = True
        code = os.waitstatus_to_exitcode(status)
        if code or step != len(LABELS) + 1:
            raise RuntimeError(f'Vim exit={code}, completed checkpoints={step-1}')
        (root / 'capture-complete.json').write_text(json.dumps({'exit': code, 'checkpoints': step-1,
                                                              'output_bytes': len(output),
                                                              'output_sha256': hashlib.sha256(output).hexdigest()}, indent=2) + '\n')
    finally:
        if not reaped:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            os.waitpid(pid, 0)
        os.close(master)
        termios.tcsetattr(0, termios.TCSANOW, settings)


def run(root, vim, vte):
    prepare(root)
    (root / 'home').mkdir()
    command = [str(vte), '--geometry=120x40', '--font=DejaVu Sans Mono 11', '--scrollback-lines=64',
               '--', sys.executable, str(Path(__file__).resolve()), 'capture', '--directory', str(root),
               '--vim', str(vim)]
    environment = os.environ.copy()
    environment.update(XDG_CONFIG_HOME=str(root / 'config'), GDK_BACKEND='x11')
    with (root / 'application.log').open('w') as log:
        app = subprocess.Popen(command, env=environment, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        try:
            deadline = time.monotonic() + 40
            acknowledged = set()
            while app.poll() is None and time.monotonic() < deadline:
                for step in range(1, len(LABELS)+1):
                    if (root / f'checkpoint-{step}.json').exists() and step not in acknowledged:
                        (root / f'ack-{step}').touch()
                        acknowledged.add(step)
                time.sleep(.02)
            if app.poll() is None:
                raise TimeoutError('VTE application did not exit')
            if app.returncode or len(acknowledged) != len(LABELS):
                raise RuntimeError(f'VTE exit={app.returncode}, checkpoints={len(acknowledged)}')
        finally:
            if app.poll() is None:
                os.killpg(app.pid, signal.SIGTERM)
                try:
                    app.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    os.killpg(app.pid, signal.SIGKILL)
                    app.wait()
    if (root / 'input.txt').read_bytes() != (root / 'expected.txt').read_bytes():
        raise ValueError('Vim did not persist the exact scripted edits')
    (root / 'run.json').write_text(json.dumps({'command': command, 'grid': [120, 40],
        'vim_sha256': hashlib.sha256(vim.read_bytes()).hexdigest(),
        'vim_version': subprocess.check_output([str(vim), '--version'], text=True),
        'file_exact': True, 'scripted_incremental_updates': 120,
        'driver_sha256': hashlib.sha256((root / 'driver.vim').read_bytes()).hexdigest(), 'labels': LABELS}, indent=2) + '\n')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=['run', 'capture'])
    parser.add_argument('--directory', type=Path, required=True)
    parser.add_argument('--vim', type=Path, required=True)
    parser.add_argument('--vte', type=Path)
    args = parser.parse_args()
    if args.mode == 'run':
        if args.vte is None:
            parser.error('run requires --vte')
        run(args.directory.resolve(), args.vim.resolve(), args.vte.resolve())
    else:
        capture(args.directory.resolve(), str(args.vim.resolve()))


if __name__ == '__main__':
    main()
