#!/usr/bin/env python3
"""Exercise large GTK search results with the mouse, keyboard and AT-SPI.

From crates/jterm_gtk_view, run
    /usr/bin/python3 tests/search_results_native.py /path/to/anvil /path/to/forge
    /usr/bin/python3 tests/search_results_native.py --mode unified /path/to/anvil /path/to/forge
    /usr/bin/python3 tests/search_results_native.py --mode filtered /path/to/anvil /path/to/forge
    /usr/bin/python3 tests/search_results_native.py --mode resize /path/to/anvil /path/to/forge

The default Block scenario covers list recycling and input. Unified also
checks the clicked match on the visible terminal. Add --mode filtered to
open the last card's output filter, refuse a hidden hit, then jump to a
retained line by its original position in an 850-line document. This mode
also uses xset to exercise key repeat and checks foreground PTY input.
The resize scenario crosses the compact breakpoint while the search sheet
is closing and checks that the original terminal receives deliberate input.

Supply one or both built GUI binaries. On Linux this needs Xvfb, xvfb-run,
xauth, dbus-run-session, xdotool, xclip, python3-gi, gir1.2-atspi-2.0 and
at-spi2-core. Each run owns an isolated X11 server, D-Bus, session host and
temporary home. Missing prerequisites exit 77 with a SKIP message. A broken
app or interaction exits nonzero and prints the relevant fixture log.
"""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

ROW = 'needle-{index:04d} diagnostic: preparing file #{index} · 项目 Ubuntu build arch-x64'
SHELL = r"""#!/usr/bin/python3
from pathlib import Path

root = Path(__file__).parent
prompt = '\x1b]133;A\x07history> \x1b]133;B\x07'
command = input(prompt)
print(f'\x1b]133;C;id=test;cmdline_url={command};cwd_url=%2Fwork%2FSample\x07')
for index in range(850):
    suffix = " show" if FILTERED and index >= 200 else ""
    print(ROW_TEMPLATE.format(index=index) + suffix)
print('\x1b]133;D;0;id=test\x07' + prompt, end='', flush=True)
(root / 'done').touch()
(root / 'receipt').write_text(input())
if FILTERED:
    # A running program owns its shortcuts on both the primary and
    # alternate screens. Read exactly the bytes from the private PTY.
    import os
    import tty
    tty.setraw(0)
    os.write(1, b'\x1b]133;C;id=program;cmdline_url=deliberate\x07')
    for label in ('primary', 'alternate'):
        if label == 'alternate':
            os.write(1, b'\x1b[?1049h')
        os.write(1, ('\r\nowner-' + label + '\r\n').encode())
        payload = bytearray()
        while not payload.endswith(b'x'):
            data = os.read(0, 128)
            if not data:
                raise SystemExit(1)
            payload += data
        (root / label).write_bytes(payload)
input()
""".replace('ROW_TEMPLATE', repr(ROW))


def skip(message):
    print(f'SKIP search results: {message}', file=sys.stderr)
    raise SystemExit(77)


@contextmanager
def private_host(binary, wait_for):
    # Reap the session host instead of letting the GUI start a detached one.
    # A short private path keeps the Unix socket inside this temporary tree.
    with tempfile.TemporaryDirectory(prefix='gtk-find-', dir='/tmp') as state:
        env = dict(os.environ, JTERM_WORKSPACE_STATE_DIR=state)
        endpoint = Path(state) / 'run/host.sock'
        with subprocess.Popen([binary, '--jterm-session-host'], env=env, cwd=state,
                              stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL) as host:
            def ready():
                if host.poll() is not None:
                    raise RuntimeError(f'Session host exited with {host.returncode}')
                return endpoint.is_socket()

            try:
                wait_for('private session host', ready)
                yield env
            finally:
                host.terminate()
                try:
                    host.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    host.kill()


def exercise(binary, mode):
    from native import Atspi, GLib, accessible_text, application_nodes, start_accessibility, wait_for
    from native_jsh import application, send, shared_screen, wait_text, window_for, xdotool

    binary = Path(binary)
    root = Path.home()
    try:
        start_accessibility()
    except GLib.Error as error:
        skip(f'AT-SPI bus unavailable ({error})')
    shell = root / 'fixture'
    filtered = mode == 'filtered'
    shell.write_text(SHELL.replace('FILTERED', str(filtered)))
    shell.chmod(0o700)
    config = root / f'{binary.name}.toml'
    terminal_mode = 'block' if mode in ('filtered', 'resize') else mode
    config.write_text(f'shell = {json.dumps(str(shell))}\nterminal_mode = "{terminal_mode}"\n'
                      'sidebar_visible = false\nagent_workspace_enabled = false\n'
                      'eva_companion_enabled = false\njsh_update_check = "never"\n')
    config.chmod(0o600)
    with private_host(binary, wait_for) as env, \
            application(binary, config, env, root / 'app.log', restore=False) as process:
        pid = process.pid
        window = window_for(pid)

        def key(*keys):
            xdotool('key', '--clearmodifiers', *keys)

        def shown():
            return (n for n in application_nodes(pid)
                    if n.get_state_set().contains(Atspi.StateType.SHOWING))

        def focused_entry():
            return next((n for n in shown() if n.get_role() == Atspi.Role.ENTRY
                         and n.get_state_set().contains(Atspi.StateType.FOCUSED)), None)

        def bounds(node):
            return node.get_component_iface().get_extents(Atspi.CoordType.WINDOW)

        def open_button(index):
            needle = f'needle-{index:04d} '
            return next((n for n in shown() if n.get_role() == Atspi.Role.PUSH_BUTTON
                         and needle in n.get_name()), None)

        def bookmark(index, active):
            button = open_button(index)
            if not button:
                return None
            row = bounds(button)
            action = 'Remove bookmark' if active else 'Bookmark this block'
            for node in shown():
                if node.get_role() != Atspi.Role.TOGGLE_BUTTON or not node.get_name().startswith(action):
                    continue
                mark = bounds(node)
                if row.y <= mark.y + mark.height / 2 < row.y + row.height:
                    return node
            return None

        def point(node, click=False):
            area = bounds(node)
            if min(area.width, area.height) <= 0:
                raise AssertionError(f'No clickable area for {node.get_name()!r}')
            xdotool('mousemove', '--window', window, str(area.x + area.width // 2),
                    str(area.y + area.height // 2))
            if click:
                xdotool('click', '1')

        def copy(index):
            suffix = ' show' if filtered and index >= 200 else ''
            expected = (ROW.format(index=index) + suffix).encode()
            key('ctrl+shift+c')
            wait_for(f'clipboard line {index}', lambda: subprocess.run(
                ['xclip', '-selection', 'clipboard', '-o'], capture_output=True, timeout=3
            ).stdout == expected)

        def output():
            return next((n for n in shown() if n.get_role() == Atspi.Role.TEXT
                         and n.get_name() == 'Completed command output'), None)

        def current_hit(index):
            node = shared_screen(pid) if mode == 'unified' else output()
            if not node:
                return False
            text = accessible_text(node)
            offset = text.find(ROW.format(index=index))
            if offset < 0:
                return False
            interface = node.get_text_iface()
            style, start, end = Atspi.Text.get_attribute_run(interface, offset + 1, False)
            if not style or (start, end) != (offset, offset + len('needle')):
                return False
            if mode != 'unified':
                return style.get('underline') == 'single'
            neighbor, _, _ = Atspi.Text.get_attribute_run(interface, end + 1, False)
            return neighbor and style.get('bg-color') != neighbor.get('bg-color')

        def check_pty():
            wait_for('focus restored to terminal', lambda: shared_screen(pid))
            send('deliberate')
            receipt = root / 'receipt'
            wait_for('deliberate input', lambda: receipt.exists() and receipt.stat().st_size)
            if receipt.read_bytes() != b'deliberate':
                raise AssertionError(f'Unexpected PTY input {receipt.read_bytes()!r}')

        xdotool('windowsize', '--sync', window, '1200', '720')
        wait_for('fixture prompt', lambda: 'history> ' in accessible_text(shared_screen(pid)))
        send('fixture')
        wait_for('completed fixture', (root / 'done').exists)
        filter_entry = None
        if filtered:
            wait_for('completed card', lambda: 'needle-0849' in accessible_text(output()))
            # Releasing both modifiers while F is held must not type text
            # into the newly opened filter.
            subprocess.run(['xset', 'r', 'rate', '250', '25'], check=True)
            xdotool('keydown', 'Alt_L', 'keydown', 'Shift_L', 'keydown', 'f')
            try:
                filter_entry = wait_for('latest card filter without preselection', focused_entry)
                xdotool('keyup', 'Shift_L', 'keyup', 'Alt_L')
                time.sleep(0.7)
            finally:
                xdotool('keyup', 'f', 'keyup', 'Shift_L', 'keyup', 'Alt_L')
            if accessible_text(filter_entry):
                raise AssertionError('A held shortcut typed into the filter')
            xdotool('type', '--clearmodifiers', '--delay', '5', '--', 'show')
            wait_for('first 200 rows removed', lambda:
                     accessible_text(output()).startswith('needle-0200 '))
            key('ctrl+shift+u', '4', '1', 'Escape')
            wait_for('Escape cancels preedit only', lambda:
                     focused_entry() == filter_entry and accessible_text(filter_entry) == 'show')
            key('alt+shift+f')
            wait_for('filter toggle restores the prompt', lambda: shared_screen(pid))
            key('alt+shift+f')
            filter_entry = wait_for('filter reopened', focused_entry)
            wait_for('filter restored its query', lambda:
                     accessible_text(filter_entry) == 'show' and
                     accessible_text(output()).startswith('needle-0200 '))

        def open_search():
            key('ctrl+shift+g')
            query = wait_for('search query focus', lambda:
                             node if (node := focused_entry()) != filter_entry else None)
            # Unified also exposes a live/reading-history status bar.
            statuses = [n for n in shown() if n.get_role() == Atspi.Role.STATUS_BAR
                        and n.get_text_iface()]
            return query, statuses

        entry, statuses = open_search()

        def search(query, count):
            key('ctrl+a')
            xdotool('type', '--clearmodifiers', '--delay', '2', '--', query)
            start = time.monotonic()
            wait_for(f'{count} results for {query!r}', lambda:
                     any(f'1 of {count} ' in (accessible_text(n) or n.get_name()) for n in statuses))
            unit = 'result' if count == 1 else 'results'
            print(f'{binary.name} {mode}: {count} {unit} after {(time.monotonic() - start) * 1000:.0f} ms')

        if mode == 'resize':
            def compact_query():
                current = focused_entry()
                if current is None or accessible_text(current) != 'needle-0009':
                    return False
                area = bounds(current)
                return area.width > 0 and 0 <= area.x < area.x + area.width <= 400

            def restored():
                if process.poll() is not None:
                    raise RuntimeError(f'{binary.name} exited during resize: {process.returncode}')
                return shared_screen(pid)

            # Target distinct points within the closing animation. Waiting
            # for a final unmap first would skip the failing transition.
            for index, delay in enumerate((0.03, 0.10, 0.155)):
                if index:
                    entry, statuses = open_search()
                search('needle-0009', 1)
                xdotool('windowsize', '--sync', window, '400', '640')
                wait_for('query in compact sheet', compact_query)
                copy(9)
                key('Escape')
                time.sleep(delay)
                xdotool('windowsize', '--sync', window, '1200', '720')
                wait_for('terminal after compact dialog dismissal', restored)
            check_pty()
            print(f'{binary.name} {mode}: three dialog transitions and PTY passed')
            return

        search('needle', 500)
        if filtered:
            key('ctrl+Home', 'Return')
            wait_for('hidden result refused', lambda:
                     any('Highlight unavailable' in accessible_text(n) for n in statuses))
            wait_for('query focus after hidden result', lambda: focused_entry() == entry)
            key('shift+Return')
            copy(0)
            key('ctrl+End')
            copy(499)
            key('Return')
            # Reusing the retained ordinal in the filtered document would
            # select 699, despite the palette identifying 499 correctly.
            wait_for('retained match underlined on row 499', lambda: current_hit(499))
            if current_hit(699):
                raise AssertionError('Filtered ordinal 699 was also marked current')
            wait_for('filter regains focus after search', lambda: focused_entry() == filter_entry)
            key('Escape')
            check_pty()
            for label in ('primary', 'alternate'):
                wait_for('foreground ' + label, lambda:
                         'owner-' + label in accessible_text(shared_screen(pid)))
                key('alt+shift+f', 'ctrl+shift+b', 'alt+shift+o', 'x')
                captured = root / label
                wait_for('input ' + label, lambda: captured.exists() and captured.stat().st_size)
                data = captured.read_bytes()
                if data != b'\x1bF\x02\x1bOx':
                    raise AssertionError(f'Unexpected foreground input on {label}: {data!r}')
            print(f'{binary.name} {mode}: filter, hidden result, retained hit and PTY passed')
            return
        key('ctrl+End')
        # Hover over another row while the keyboard selection is at the end.
        # GTK single-click activation would steal the selection on hover.
        point(wait_for('penultimate row', lambda: open_button(498)))
        copy(499)
        search('needle-0009', 1)
        copy(9)
        search('needle', 500)
        # Continuous review jumps to the current row and advances exactly
        # once, leaving the keyboard in the query and the PTY untouched.
        key('ctrl+Home', 'shift+Return')
        wait_for('query focus after review', focused_entry)
        copy(1)
        if mode == 'unified':
            wait_for('first reviewed line in the background', lambda: ROW.format(index=0) in
                     accessible_text(shared_screen(pid, Atspi.StateType.SHOWING)))
        key('ctrl+End')
        point(wait_for('penultimate bookmark', lambda: bookmark(498, False)), click=True)
        wait_for('bookmark updated its sibling', lambda: bookmark(499, True))
        wait_for('query focus after bookmark', focused_entry)
        key('ctrl+Home')
        wait_for('first page sees the same bookmark', lambda: bookmark(1, True))
        key('ctrl+shift+b')
        wait_for('keyboard bookmark removal', lambda: bookmark(1, False))
        key('ctrl+End')
        wait_for('last page sees removal', lambda: bookmark(498, False))
        copy(499)
        if accessible_text(entry) != 'needle':
            raise AssertionError(f'Query changed to {accessible_text(entry)!r}')
        point(wait_for('jump to another row', lambda: open_button(498)), click=True)
        wait_for('focus restored to terminal', lambda: shared_screen(pid))
        if mode == 'unified':
            # 499 was selected by keyboard. A click on 498 must show that
            # exact row, hundreds of lines away from both heading and tail.
            wait_text(pid, ROW.format(index=498))
        wait_for('row 498 has the active match', lambda: current_hit(498))
        check_pty()
        print(f'{binary.name} {mode}: 500 results, review, exact copy, bookmark sync and PTY passed')


@contextmanager
def private_home():
    root = Path(tempfile.mkdtemp(prefix='gtk-results-', dir='/tmp'))
    try:
        yield root
    finally:
        # Some desktops start a document portal even for private D-Bus
        # sessions. Its FUSE mount can briefly outlive dbus-run-session.
        deadline = time.monotonic() + 5
        while any(row.split()[4].startswith(f'{root}/') for row in
                  Path('/proc/self/mountinfo').read_text().splitlines()):
            if time.monotonic() >= deadline:
                raise RuntimeError(f'Cannot safely remove {root} while a mount is active')
            time.sleep(0.05)
        shutil.rmtree(root)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--mode', choices=('block', 'chat', 'unified', 'filtered', 'resize'), default='block')
    parser.add_argument('binaries', nargs='+', type=Path)
    args = parser.parse_args()
    binaries = [path.absolute() for path in args.binaries]
    for binary in binaries:
        if binary.name not in ('anvil', 'forge') or not (binary.is_file() and os.access(binary, os.X_OK)):
            parser.error(f'Expected an executable named anvil or forge, got {binary}')
    tools = ('Xvfb', 'xvfb-run', 'xauth', 'dbus-run-session', 'xdotool', 'xclip')
    if args.mode == 'filtered':
        tools += ('xset',)
    missing = [tool for tool in tools if not shutil.which(tool)]
    if missing:
        skip('missing ' + ', '.join(missing))
    try:
        import gi
        gi.require_version('Atspi', '2.0')
    except (ImportError, ValueError) as error:
        skip(f'Python AT-SPI bindings unavailable ({error})')
    for binary in binaries:
        with private_home() as tmp:
            env = {k: v for k, v in os.environ.items() if not k.startswith(
                ('ANVIL_', 'FORGE_', 'JSH_', 'JTERM_', 'BASH_ENV', 'AT_SPI_', 'DBUS_',
                 'DISPLAY', 'WAYLAND_DISPLAY', 'XAUTHORITY', 'PYTHONPATH'))}
            for key in ('HOME', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME',
                        'XDG_STATE_HOME', 'XDG_RUNTIME_DIR', 'CODEX_HOME', 'CLAUDE_CONFIG_DIR'):
                path = tmp / key
                path.mkdir(mode=0o700)
                env[key] = str(path)
            env.update(LC_ALL='C.UTF-8', GDK_BACKEND='x11', GSK_RENDERER='cairo', GTK_A11Y='atspi',
                       GDK_DEBUG='no-portals', ADW_DISABLE_PORTAL='1',
                       GTK_IM_MODULE='simple', GSETTINGS_BACKEND='memory', GIO_USE_VFS='local')
            result = subprocess.run([
                'xvfb-run', '-a', '-s', '-screen 0 1600x900x24 -nolisten tcp -noreset',
                'dbus-run-session', '--', sys.executable, '-B', '-s', '-u', '-c',
                'import sys, search_results_native as test; test.exercise(*sys.argv[1:])', binary, args.mode,
            ], cwd=Path(__file__).resolve().parent, env=env)
            if result.returncode:
                raise SystemExit(result.returncode)


if __name__ == '__main__':
    main()
