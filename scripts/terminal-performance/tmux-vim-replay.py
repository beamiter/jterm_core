#!/usr/bin/env python3
"""Linux tmux + Vim PTY witness and actual_frame_replay differential.

Requires Python 3.11+, tmux, Vim and xterm-256color / tmux-256color terminfo.
Run with two or more release actual_frame_replay executables, for example

    python3 tmux-vim-replay.py ./before ./after --out ./tmux-vim-result

Use --recording ./tmux-vim-result with a new output directory to replay
the same bytes and checkpoints without starting tmux or Vim again.
The output directory must be new. Its .bin file contains terminal escape
sequences. The witness records tmux client output at a fixed 80x24. The
recording has no outer terminal emulator answering capability probes.
Each engine sees identical bytes in fixed chunks, independent of PTY read
boundaries. Snapshot and receiver replays validate frame reconstruction.
The five recorded prefixes also check specific visible Unicode cell and
cluster counts against the current Rust Debug format. Unsupported controls
are reported separately. Equal results do not establish VT conformance.
"""

import argparse
import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pty
import select
import shutil
import subprocess
import tempfile
import termios
import time

ROWS, COLS = 24, 80
INITIAL = 'INITIAL 中文 e\u0301 🙂'
EDITED = 'EDITED 汉字 e\u0301 🚀'
BOTTOM = 'ENDMARK 尾页 o\u0308 🐧'
CONTROLS = {
    'foreground query': b'\x1b]10;?\x1b\\',
    'background query': b'\x1b]11;?\x1b\\',
    'reset private mode 7727': b'\x1b[?7727l',
}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def controlling_terminal():
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


def capture(root):
    # Do not inherit TMUX, VIMINIT, shell startup hooks or user directories.
    env = dict(HOME=str(root), TMPDIR=str(root), SHELL='/bin/sh', PATH=os.defpath,
               TERM='xterm-256color', LC_ALL='C.UTF-8', XDG_CONFIG_HOME=str(root))
    for key in ('LD_LIBRARY_PATH', 'TERMINFO', 'TERMINFO_DIRS', 'VIMRUNTIME'):
        if key in os.environ:
            env[key] = os.environ[key]
    vim, tmux = shutil.which('vim'), shutil.which('tmux')
    if not vim or not tmux:
        raise RuntimeError('vim and tmux must both be on PATH')
    config = root / 'tmux.conf'
    config.write_text('set -g status off\nset -g escape-time 10\n'
                      'set -g default-terminal tmux-256color\n')
    text = '\n'.join([INITIAL, *(f'row-{n:03}' for n in range(80)), BOTTOM]) + '\n'
    sample = root / 'sample.txt'
    sample.write_bytes(text.encode())
    expected = text.replace(INITIAL, EDITED).encode()
    base = [tmux, '-u', '-S', root / 'private.sock', '-f', config]
    start = [*base, 'new-session', '-s', 'replay', '-n', 'editor', '--', vim,
             '-N', '-u', 'NONE', '-U', 'NONE', '-i', 'NONE', '-n', '-X',
             '--noplugin', '-c', 'set encoding=utf-8 nomodeline mouse= noshowmode', sample.name]
    controls = [*base, '-N']
    master, slave = pty.openpty()
    data = bytearray()
    checkpoints = []

    def pump(timeout):
        if not select.select([master], [], [], timeout)[0]:
            return
        try:
            part = os.read(master, 65536)
        except OSError as exc:
            if exc.errno != errno.EIO:
                raise
            return False
        if not part:
            return False
        data.extend(part)
        return True

    def check(action, keys, marker, copies=1):
        before = len(data)
        if keys and os.write(master, keys.encode()) != len(keys.encode()):
            raise RuntimeError(f'short PTY write at {action}')
        deadline = time.monotonic() + 12
        pane = ''
        while time.monotonic() < deadline:
            result = pump(.05)
            if result is False:
                raise RuntimeError(f'tmux exited at {action}: {data[-250:]!r}')
            if result or len(data) == before:
                continue
            # Require a quiet outer PTY and the independently observed inner
            # pane state. A key write by itself does not prove Vim acted.
            pane = subprocess.check_output([*controls, 'capture-pane', '-p', '-t', 'replay'],
                                           env=env, cwd=root, timeout=3).decode()
            if pane.count(marker) == copies:
                checkpoints.append(dict(action=action, end=len(data), copies=copies,
                                        pane_sha256=digest(pane.encode())))
                return
        raise RuntimeError(f'Vim did not reach {action}: {pane[:160]!r} {pane[-160:]!r}')

    client = None
    try:
        termios.tcsetwinsize(slave, (ROWS, COLS))
        client = subprocess.Popen(start, cwd=root, env=env, stdin=slave, stdout=slave,
                                  stderr=slave, start_new_session=True,
                                  preexec_fn=controlling_terminal)
        os.close(slave)
        slave = None
        check('open', '', INITIAL)
        geometry = subprocess.check_output(
            [*controls, 'display-message', '-p', '-t', 'replay', '#{pane_width} #{pane_height}'],
            env=env, cwd=root, timeout=3)
        if geometry.strip() != f'{COLS} {ROWS}'.encode():
            raise RuntimeError(f'unexpected pane size {geometry!r}')
        check('edit', 'gg0C' + EDITED + '\x1b', EDITED)
        check('scroll', 'G', BOTTOM)
        check('split', ':vsplit\r', BOTTOM, 2)
        check('restore', ':only\rgg', EDITED)
        if os.write(master, b':wq\r') != 4:
            raise RuntimeError('short save command')
        deadline = time.monotonic() + 12
        while pump(.05) is not False:
            if time.monotonic() > deadline:
                raise TimeoutError('Vim save did not finish')
        if client.wait(timeout=3) != 0 or sample.read_bytes() != expected:
            raise RuntimeError('tmux exit or UTF-8 file content disagreed')
    finally:
        if slave is not None:
            os.close(slave)
        os.close(master)
        if (root / 'private.sock').exists():
            subprocess.run([*controls, 'kill-server'], env=env, cwd=root,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=3)
        if client is not None and client.poll() is None:
            client.kill()
            client.wait()
    for marker in ('中文', '汉字', 'e\u0301', '🚀', '尾页', '🐧', '\x1b[?1049h', '\x1b[?1049l'):
        if marker.encode() not in data:
            raise RuntimeError(f'missing outer PTY marker {marker!r}')
    return data, dict(
        checkpoints=checkpoints, saved_sha256=digest(expected),
        vim=subprocess.check_output([vim, '--version'], env=env).decode().splitlines()[0],
        tmux=subprocess.check_output([tmux, '-V'], env=env).decode().strip())


def witness(binary, path, chunk, live, stage=None):
    flags = ['--receiver'] if live else []
    command = [binary, *flags, 'verify', str(chunk), str(ROWS), str(COLS), path]
    count = (path.stat().st_size + chunk - 1) // chunk
    if not count:
        raise ValueError(f'empty replay input {path}')
    sha = hashlib.sha256()
    label = path.name.encode()
    # Frame Debug records can be large. Keep at most a single record in memory.
    with subprocess.Popen(command, stdout=subprocess.PIPE) as proc:
        for index in range(count):
            line = proc.stdout.readline()
            parts = line.split(b' ', 7)
            if len(parts) != 8 or parts[0] != label or int(parts[1]) != index:
                raise ValueError(f'bad packet {index} from {binary}')
            unsupported = int(parts[5])
            sha.update(line)
        tail = proc.stdout.readline()
        if not tail.startswith(label + b' retained ') or proc.stdout.read(1):
            raise ValueError(f'incomplete retained text witness from {binary}')
        sha.update(tail)
    if proc.returncode:
        raise subprocess.CalledProcessError(proc.returncode, command)
    if stage is not None:
        # Unlike a digest comparison alone, this catches a common loss of
        # wide characters or combining marks in all versions of the engine.
        action = stage['action']
        glyphs, cluster = {
            'open': ('中文🙂', r'e\u{301}'),
            'scroll': ('尾页🐧', r'o\u{308}'),
            'split': ('尾页🐧', r'o\u{308}'),
        }.get(action, ('汉字🚀', r'e\u{301}'))
        tokens = [f"character: '{ch}'" for ch in glyphs] + [f'Text("{cluster}")']
        frame = parts[7].decode()
        if 'screen: Alternate' not in frame or any(
            frame.count(token) != stage['copies'] for token in tokens
        ):
            raise ValueError(f'wrong Unicode cells at {action} in {binary}')
    return dict(packets=count, unsupported=unsupported, sha256=sha.hexdigest())


def load_capture(directory):
    data = (directory / 'tmux-vim.bin').read_bytes()
    report = json.loads((directory / 'result.json').read_text())
    if digest(data) != report['capture_sha256'] or (report['rows'], report['cols']) != (ROWS, COLS):
        raise ValueError('recording digest or dimensions changed')
    stages = report['checkpoints']
    expected = [('open', 1), ('edit', 1), ('scroll', 1), ('split', 2), ('restore', 1)]
    if [(s['action'], s['copies']) for s in stages] != expected:
        raise ValueError('unexpected Vim checkpoint sequence')
    offset = 0
    for stage in stages:
        if not offset < stage['end'] < len(data):
            raise ValueError('invalid Vim checkpoint offset')
        offset = stage['end']
    return data, {key: report[key] for key in ('checkpoints', 'saved_sha256', 'vim', 'tmux')}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('engines', nargs='+', type=Path)
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--recording', type=Path)
    args = parser.parse_args()
    engines = [path.resolve(strict=True) for path in args.engines]
    if len(set(engines)) < 2:
        parser.error('supply at least two different replay executable paths')
    if args.out.exists():
        parser.error('output already exists')
    with tempfile.TemporaryDirectory(prefix='jterm-vim-') as tmp:
        root = Path(tmp)
        data, report = load_capture(args.recording) if args.recording else capture(root)
        path = root / 'tmux-vim.bin'
        path.write_bytes(data)
        report.update(rows=ROWS, cols=COLS, bytes=len(data), capture_sha256=digest(data),
                      binaries=[dict(name=p.name, sha256=digest(p.read_bytes())) for p in engines],
                      modes=['snapshot', 'receiver'], cases=[], isolated_controls=[],
                      scope='Outer tmux PTY output replay, no physical display or input latency')

        def compare(source, chunk, stage=None):
            results = [witness(engine, source, chunk, live, stage)
                       for live in (False, True) for engine in engines]
            if any(value != results[0] for value in results[1:]):
                raise ValueError(f'differential mismatch for {source.name}/{chunk}: {results}')
            return results[0]

        for chunk in (4096, 257):
            report['cases'].append(dict(chunk=chunk, **compare(path, chunk)))
        for stage in report['checkpoints']:
            prefix = root / (stage['action'] + '.bin')
            prefix.write_bytes(data[:stage['end']])
            stage['replay'] = compare(prefix, 4096, stage)
        for name, raw in CONTROLS.items():
            if raw in data:
                control = root / 'control.bin'
                control.write_bytes(raw)
                report['isolated_controls'].append(dict(
                    name=name, hex=raw.hex(), occurrences=data.count(raw),
                    unsupported_per_occurrence=compare(control, 4096)['unsupported']))
        args.out.mkdir(mode=0o700, parents=True)
        (args.out / path.name).write_bytes(data)
        (args.out / 'result.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()
