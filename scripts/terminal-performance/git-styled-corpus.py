#!/usr/bin/env python3
"""Capture real Git colored graph and RGB diff output from a private fixture."""
import argparse
import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import termios
import time


def terminal_capture(command, environment):
    pid, master = pty.fork()
    if pid == 0:
        fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
        os.execve(command[0], command, environment)
    data = bytearray()
    reaped = False
    try:
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            if not select.select([master], [], [], .1)[0]:
                continue
            try:
                part = os.read(master, 65536)
            except OSError as error:
                if error.errno != errno.EIO:
                    raise
                break
            if not part:
                break
            data.extend(part)
        else:
            raise TimeoutError('Git PTY capture timed out')
        _, status = os.waitpid(pid, 0)
        reaped = True
        if os.waitstatus_to_exitcode(status):
            raise RuntimeError(f'Git command failed {data.decode(errors="replace")}')
        return bytes(data)
    finally:
        if not reaped:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            os.waitpid(pid, 0)
        os.close(master)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--directory', type=Path, required=True)
    parser.add_argument('--git', type=Path, default=Path('/usr/bin/git'))
    parser.add_argument('--variants', type=int, default=16)
    args = parser.parse_args()
    if not 1 <= args.variants <= 100:
        parser.error('variants must be1..100')
    root = args.directory.resolve()
    root.mkdir(parents=True, exist_ok=False)
    repo = root / 'repo'
    repo.mkdir()
    home = root / 'home'
    home.mkdir()
    environment = {'PATH': os.defpath, 'HOME': str(home), 'GIT_CONFIG_NOSYSTEM': '1',
                   'GIT_CONFIG_GLOBAL': '/dev/null', 'TERM': 'xterm-256color',
                   'LC_ALL': 'C.UTF-8', 'LANG': 'C.UTF-8', 'GIT_PAGER': 'cat'}
    git = str(args.git.resolve())

    def run(*arguments):
        return subprocess.check_output([git, '-C', str(repo), *arguments],
                                       env=environment, stderr=subprocess.STDOUT)

    def commit(message, number):
        environment['GIT_AUTHOR_DATE'] = f'2026-12-11T00:{number:02}:00+0000'
        environment['GIT_COMMITTER_DATE'] = environment['GIT_AUTHOR_DATE']
        run('add', '.')
        run('commit', '-q', '-m', message)

    run('init', '-q', '--initial-branch=main')
    run('config', 'user.name', 'Fixture 界 é')
    run('config', 'user.email', 'fixture@example.test')
    configuration = {
        'core.quotePath': 'false', 'color.ui': 'always',
        'color.decorate.branch': 'bold #e5c07b', 'color.decorate.HEAD': 'bold #61afef',
        'color.diff.meta': 'bold #61afef', 'color.diff.frag': 'ul #c678dd',
        'color.diff.old': 'bold #e06c75 #2b1518', 'color.diff.new': '#98c379 #182318',
        'color.diff.context': '#abb2bf', 'log.graphColors': 'red,green,blue,magenta,cyan',
    }
    for key, value in configuration.items():
        run('config', key, value)
    for file in range(8):
        lines = [f'    let value_{line:03} = "module{file} 界 é 🙂 old {line * 13:04}";' for line in range(24)]
        (repo / f'模块{file}.rs').write_text('\n'.join(lines) + '\n')
    (repo / 'history.txt').write_text('Git styled history fixture\n')
    commit('Initial modules 界 é 🙂', 0)
    for number in range(1, 13):
        with (repo / 'history.txt').open('a') as output:
            output.write(f'main {number:02} 界 é marker {number * 31}\n')
        commit(f'Main revision {number:02} 界 é 🙂', number)
    run('checkout', '-qb', 'feature/色')
    for number in range(13, 22):
        with (repo / 'feature.txt').open('a') as output:
            output.write(f'feature {number:02} 雪 é marker {number * 17}\n')
        commit(f'Feature revision {number:02} 雪 é', number)
    run('checkout', '-q', 'main')
    for number in range(22, 28):
        with (repo / 'history.txt').open('a') as output:
            output.write(f'main {number:02} 界 é marker {number * 31}\n')
        commit(f'Parallel main {number:02} 界', number)
    environment['GIT_AUTHOR_DATE'] = environment['GIT_COMMITTER_DATE'] = '2026-12-11T00:28:00+0000'
    run('merge', '--no-ff', '--no-edit', 'feature/色')
    for file in range(8):
        path = repo / f'模块{file}.rs'
        lines = path.read_text().splitlines()
        for line in range(4, 20):
            lines[line] = f'    let changed_{line:03} = "module{file} 語 é 🙂 new {line * 29:04}";'
        path.write_text('\n'.join(lines) + '\n')
    data = bytearray()
    segments = []
    command = [git, '-C', str(repo), '--no-pager', 'log', '--all', '--graph', '--decorate', '--oneline', '--color=always']
    part = terminal_capture(command, environment)
    segments.append({'kind': 'graph', 'command': command, 'offset': 0, 'bytes': len(part),
                     'sha256': hashlib.sha256(part).hexdigest()})
    data.extend(part)
    for variant in range(args.variants):
        for file in range(8):
            path = repo / f'模块{file}.rs'
            lines = path.read_text().splitlines()
            for line in range(4, 20):
                lines[line] = f'    let changed_{line:03} = "module{file} 語 é 🙂 case{variant:03} value{line * 29 + variant * 101:06}";'
            path.write_text('\n'.join(lines) + '\n')
        command = [git, '-C', str(repo), '--no-pager', 'diff', '--stat', '--patch', '--color=always']
        part = terminal_capture(command, environment)
        segments.append({'kind': 'diff', 'variant': variant, 'command': command,
                         'offset': len(data), 'bytes': len(part),
                         'sha256': hashlib.sha256(part).hexdigest()})
        data.extend(part)
    (root / 'git-output.bin').write_bytes(data)
    (root / 'working.patch').write_bytes(run('-c', 'color.ui=false', 'diff', '--binary'))
    run('bundle', 'create', str(root / 'fixture.bundle'), '--all')
    record = {'schema': 'git-styled-corpus/v1', 'grid': [120, 40],
              'git_version': run('--version').decode().strip(),
              'git_sha256': hashlib.sha256(Path(git).read_bytes()).hexdigest(),
              'head': run('rev-parse', 'HEAD').decode().strip(), 'config': configuration,
              'segments': segments, 'output_bytes': len(data),
              'output_sha256': hashlib.sha256(data).hexdigest(),
              'working_tree_variants': args.variants,
              'line_endings': 'Actual PTY output with normal ONLCR line discipline, no manual conversion',
              'environment': environment}
    (root / 'capture.json').write_text(json.dumps(record, indent=2) + '\n')
    print(json.dumps({'bytes': len(data), 'segments': [row['bytes'] for row in segments]}))


if __name__ == '__main__':
    main()
