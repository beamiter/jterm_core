#!/usr/bin/env python3
"""Verify keyboard protocols, text input and paste order at a real frontend's PTY."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import runpy
import select
import shlex
import subprocess
import sys
import tempfile
import time


ORACLES = Path(__file__).resolve().parents[2] / 'crates/jterm_gtk_view/tests'
SUITES = ('functions', 'system', 'plain_release')
PRESENTATIONS = ('shell', 'block', 'unified', 'chat')
PASTE_TEXT = '中文'.encode()
PASTE_CHORD = 'ctrl+shift+v'
PASTE_CODES = {'ctrl': 29, 'shift': 42, 'v': 47, 'z': 44, 'a': 30, 'Return': 28}
LOCAL_SUITES = ('ime', 'paste', 'paste-refusal')
# Leave X11 modifier positions 203..207 untouched.
SPECIAL = dict(zip((f'F{n}' for n in range(13, 36)), [*range(191, 203), *range(220, 231)], strict=True))
SPECIAL.update(Multi_key=231, dead_acute=232)


def authorize_ime_commit(root, record):
    # Only the foreground PTY can tell whether preedit text has leaked.
    # Let that same process authorize the commit after a quiet interval.
    control = root / 'ime'
    deadline = time.monotonic() + 8
    while not (control / 'preedit').exists():
        if time.monotonic() >= deadline:
            raise TimeoutError('no Wayland preedit')
        time.sleep(.02)
    if select.select([0], [], [], .4)[0]:
        record['premature_hex'] = os.read(0, 256).hex()
        raise AssertionError('input arrived before IME commit')
    record['preedit_quiet_ms'] = 400
    (control / 'commit').touch(exist_ok=False)


def paste_vectors():
    bracketed = b'\x1b[200~' + PASTE_TEXT + b'\x1b[201~'
    for mode, setting, text in (('bracketed', b'h', bracketed), ('plain', b'l', PASTE_TEXT)):
        setup = b'\x1b[?2004' + setting + b'\x1b[=0;1u'
        for label, keys, expected in (
            ('single', [PASTE_CHORD, 'z'], text + b'z'),
            ('double', [PASTE_CHORD, PASTE_CHORD, 'z'], text * 2 + b'z'),
            ('interleaved', [PASTE_CHORD, 'a', PASTE_CHORD, 'z'], text + b'a' + text + b'z'),
        ):
            yield dict(id=f'{mode}-paste-{label}', setup=setup, reply=b'\x1b[?0u',
                       keys=keys, expected=expected, burst=True)

    # Report-all includes physical left Ctrl/Shift press and release records.
    # The V shortcut itself stays with the host in both modes.
    for flags in (3, 31):
        frame = bracketed if flags == 3 else (
            b'\x1b[57442;5u\x1b[57441;6u' + bracketed + b'\x1b[57441;5:3u\x1b[57442;1:3u')
        a = (b'a' if flags == 3 else b'\x1b[97;;97u') + b'\x1b[97;1:3u'
        z = (b'z' if flags == 3 else b'\x1b[122;;122u') + b'\x1b[122;1:3u'
        for label, keys, expected in (
            ('single', [PASTE_CHORD, 'z'], frame + z),
            ('interleaved', [PASTE_CHORD, 'a', PASTE_CHORD, 'z'], frame + a + frame + z),
        ):
            yield dict(id=f'kitty-{flags}-paste-{label}', setup=f'\x1b[?2004h\x1b[={flags};1u'.encode(),
                       reply=f'\x1b[?{flags}u'.encode(), keys=keys, expected=expected, burst=True)


def confirm_raw_witness(root, record):
    import termios
    flags = termios.tcgetattr(0)[3]
    if flags & (termios.ICANON | termios.ECHO | termios.ISIG) or os.getpgrp() != os.tcgetpgrp(0):
        raise RuntimeError('paste probe requires its own foreground raw PTY')
    record['raw_foreground'] = True
    (root / f"raw-{record['case']}").touch(exist_ok=False)


def paste_refusal_vectors():
    frame = b'\x1b[200~' + PASTE_TEXT + b'\x1b[201~'
    submit = [PASTE_CHORD, 'Return']
    for label, marker, keys, expected in (
        ('return-before', PASTE_TEXT, ['Return'], b'\r'),
        ('paste-before', PASTE_TEXT, submit, frame + b'\r'),
        ('empty', b'', submit, b''),
        ('empty-after-input', b'', ['a', *submit], b'a'),
        ('control-only', b'\x01', submit, b''),
        ('paste-after', PASTE_TEXT, submit, frame + b'\r'),
        ('return-after', PASTE_TEXT, ['Return'], b'\r'),
    ):
        yield dict(id=f'guard-{label}', setup=b'\x1b[?2004h\x1b[=0;1u', reply=b'\x1b[?0u',
                   keys=keys, expected=expected, burst=True, clipboard=marker,
                   on_ready=confirm_raw_witness, wait_for_refusal=marker != PASTE_TEXT)

    # Physical Ctrl and Shift were admitted before the host paste. A failed
    # clipboard read must retain their releases, without admitting Return.
    modifiers = b'\x1b[57442;5u\x1b[57441;6u\x1b[57441;5:3u\x1b[57442;1:3u'
    for flags in (31, 3):
        chord = modifiers if flags == 31 else b''
        letter = (b'\x1b[97;;97u' if flags == 31 else b'a') + b'\x1b[97;1:3u'
        for label, marker, keys, expected in (
            ('empty', b'', submit, chord),
            ('empty-after-input', b'', ['a', *submit], letter + chord),
            ('control-only', b'\x01', submit, chord),
        ):
            yield dict(id=f'kitty-{flags}-{label}', setup=f'\x1b[?2004h\x1b[={flags};1u'.encode(),
                       reply=f'\x1b[?{flags}u'.encode(), keys=keys, expected=expected,
                       burst=True, clipboard=marker, on_ready=confirm_raw_witness,
                       wait_for_refusal=True)


def vectors(suites, app=None):
    cases = [dict(id='ordinary-input', setup=b'\x1b[=0;1u', reply=b'\x1b[?0u',
                  keys=['z'], expected=b'z')]
    for name in suites:
        if name == 'paste-refusal':
            cases.extend(paste_refusal_vectors())
            continue
        if name == 'paste':
            cases.extend(paste_vectors())
            continue
        if name == 'ime':
            cases.extend([
                dict(id='wayland-ime-commit', setup=b'\x1b[=31;1u', reply=b'\x1b[?31u',
                     keys=['ime'], expected='你'.encode(), on_ready=authorize_ime_commit),
                dict(id='ordinary-after-ime', setup=b'\x1b[=0;1u', reply=b'\x1b[?0u',
                     keys=['z'], expected=b'z'),
            ])
            continue
        suite = runpy.run_path(str(ORACLES / f'keyboard_{name}.py'))['CASES']
        for case in suite:
            if case.get('expected') == b'':
                # Legacy modes must ignore these symbols. Wait for a following
                # ordinary key before renegotiating, even on a slow renderer.
                case = dict(case, keys=[*case['keys'], 'z'], expected=b'z')
            cases.append(case)
        if name == 'layout' and app in ('ember', 'frost'):
            # Both apps accept explicit terminal control actions. These two
            # symbols occupy the same position in their respective layouts.
            cases.extend([
                dict(id='ru-explicit-binding', x11_layout='ru', setup=b'\x1b[=3;1u',
                     reply=b'\x1b[?3u', keys=['ctrl+shift+Cyrillic_ef'], expected=b'\x0c'),
                dict(id='us-physical-binding', x11_layout='us', setup=b'\x1b[=3;1u',
                     reply=b'\x1b[?3u', keys=['ctrl+shift+a'], expected=b'\x04'),
            ])
        if name == 'plain_release':
            # Ctrl+Shift+C stays with the host. A nonempty private clipboard
            # must never turn Ctrl+Alt+V into a paste.
            cases.append(dict(id='clipboard-chord-routing', setup=b'\x1b[=3;1u',
                              reply=b'\x1b[?3u', keys=['ctrl+alt+c', 'ctrl+alt+v', 'ctrl+shift+c', 'z'],
                              expected=b'\x1b[99;7u\x1b[99;7:3u\x1b[118;7u\x1b[118;7:3uz\x1b[122;1:3u'))
            for label, keys in [('shift', ['dead_acute', 'shift+a']),
                                ('caps', ['Caps_Lock', 'dead_acute', 'a', 'Caps_Lock'])]:
                cases.append(dict(id=f'dead-acute-{label}', setup=b'\x1b[=6;1u',
                                  reply=b'\x1b[?6u', keys=keys, expected='Á'.encode()))
    return cases


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def wait_for(process, description, check, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = check()
        if result:
            return result
        if process.poll() is not None:
            raise RuntimeError(f'frontend exited waiting for {description}, see app.log')
        time.sleep(.04)
    raise TimeoutError(description)


def drive(process, destination, cases, key, report, env, spawn):
    def ready(number):
        state = destination / 'state.json'
        if not state.exists():
            return False
        value = json.loads(state.read_text())
        if value['status'] == 'failed':
            raise AssertionError(value)
        return value == {'case': number, 'status': 'ready'}

    marker = None
    for number, case in enumerate(cases):
        wait_for(process, case['id'], lambda: ready(number))
        if number == 0:
            owner = json.loads((destination / 'pty.json').read_text())
            if owner['pgrp'] != owner['foreground_pgrp']:
                raise AssertionError(f'keyboard witness is not in the foreground: {owner}')
        if 'clipboard' in case:
            if marker != case['clipboard']:
                marker = case['clipboard']
                clipboard = seed_clipboard(env, spawn, marker)
                time.sleep(.25)  # let the compositor deliver the new selection
            wait_for(process, 'foreground raw PTY', (destination / f'raw-{number}').is_file)
            pid = owner['pid']
            cmd = Path(f'/proc/{pid}/cmdline').read_bytes().split(b'\x00')
            expected = [b'-B', os.fsencode(Path(__file__).resolve()), b'witness', os.fsencode(destination)]
            if (clipboard.poll() is not None or os.getpgid(pid) != owner['pgrp']
                    or cmd[1:5] != expected):
                raise RuntimeError('clipboard owner or foreground witness changed')
        if case.get('x11_layout'):
            key(layout=case['x11_layout'])
        if case.get('hold'):
            repeated = destination / f'repeat-{number:02d}.json'

            def wait_for_repeat():
                def check():
                    ready(number)  # Raise the witness error on malformed or missing repeats.
                    return repeated.exists()
                wait_for(process, 'PTY key repeat', check)

            key(case['hold'], wait_repeat=wait_for_repeat)
        else:
            key(*case['keys'], burst=case.get('burst', False))
        if case.get('wait_for_refusal'):
            # Keep the raw witness parked before reading. Even a late Return
            # after the asynchronous read timeout must fail this case.
            started = time.monotonic()
            time.sleep(4.1)
            report.setdefault('refusal_wait_ms', {})[case['id']] = int((time.monotonic() - started) * 1000)
        pending = destination / 'sent.tmp'
        pending.write_text(json.dumps({'case': number}))
        pending.replace(destination / 'sent.json')
        receipt = destination / f'case-{number:02d}.json'
        wait_for(process, case['id'], receipt.exists)
        record = json.loads(receipt.read_text())
        if (record['status'] != 'passed' or record['id'] != case['id']
                or record['actual_query_hex'] != case['reply'].hex()):
            raise AssertionError(record)
        if case.get('hold'):
            # The witness matches the entire repeat grammar, including key-up.
            if record['repeat_count'] < 1:
                raise AssertionError(record)
        elif record['actual_input_hex'] != case['expected'].hex():
            raise AssertionError(record)
        report['passed'].append(case['id'])
    wait_for(process, 'complete PTY result', (destination / 'result.json').exists)


def x11_burst(display, symbols):
    # Flush one batch to the private Xvfb. Starting xdotool for each
    # chord lets the clipboard owner finish before the next key arrives.
    import ctypes as c
    x11 = c.CDLL('libX11.so.6')
    xtst = c.CDLL('libXtst.so.6')
    x11.XOpenDisplay.restype = c.c_void_p
    xtst.XTestFakeKeyEvent.argtypes = [c.c_void_p, c.c_uint, c.c_int, c.c_ulong]
    session = c.c_void_p(x11.XOpenDisplay(display.encode()))
    if not session:
        raise RuntimeError('private display closed')
    try:
        for combo in symbols:
            keys = combo.split('+')
            for pressed, sequence in ((1, keys), (0, reversed(keys))):
                for symbol in sequence:
                    if not xtst.XTestFakeKeyEvent(session, PASTE_CODES[symbol] + 8, pressed, 0):
                        raise RuntimeError('XTest did not accept the key event')
        x11.XSync(session, 0)
    finally:
        x11.XCloseDisplay(session)


def private_x11(env, spawn, screen='1280x900x24'):
    def xdo(*args, check=True):
        return subprocess.run(['xdotool', *args], env=env, timeout=8, capture_output=True,
                              text=True, check=check).stdout.strip()

    server = spawn('xvfb', ['Xvfb', '-displayfd', '1', '-screen', '0', screen,
                            '-nolisten', 'tcp', '-noreset'], stdout=subprocess.PIPE, text=True)
    if not select.select([server.stdout], [], [], 10)[0]:
        raise TimeoutError('private Xvfb startup')
    display = server.stdout.readline().strip()
    if not display.isdecimal():
        raise RuntimeError('Xvfb did not assign a private display')
    env['DISPLAY'] = ':' + display
    wait_for(server, 'Xvfb readiness', lambda: xdo('getdisplaygeometry', check=False))
    return xdo


def x11(env, spawn, launch):
    xdo = private_x11(env, spawn)
    keymap = ''.join(f'keycode {code} = {symbol}\n' for symbol, code in SPECIAL.items())
    subprocess.run(['xmodmap', '-'], env=env, input=keymap, text=True, check=True, timeout=5)
    process = spawn('app', launch, stdout=subprocess.DEVNULL)
    windows = wait_for(process, 'mapped window', lambda: xdo(
        'search', '--onlyvisible', '--pid', str(process.pid), check=False), timeout=30)
    window = windows.splitlines()[-1]
    xdo('windowfocus', '--sync', window)

    def key(*symbols, wait_repeat=None, layout=None, burst=False):
        if layout:
            subprocess.run(['setxkbmap', '-layout', layout], env=env, check=True, timeout=5)
            time.sleep(.2)
        if xdo('getwindowfocus') != window:
            raise AssertionError('frontend lost input focus')
        if burst:
            return x11_burst(env['DISPLAY'], symbols)
        if wait_repeat:
            xdo('keydown', *symbols)
            try:
                wait_repeat()
            finally:
                xdo('keyup', *symbols)
            return
        for symbol in symbols:
            # Keep modifiers down until the key-up is delivered.
            *prefix, name = symbol.split('+')
            modifiers = [{'ctrl': 'Control_L', 'shift': 'Shift_L', 'alt': 'Alt_L'}[m]
                         for m in prefix]
            args = []
            for modifier in modifiers:
                args.extend(['keydown', modifier])
            args.extend(['key', '--delay', '80', name])
            for modifier in reversed(modifiers):
                args.extend(['keyup', modifier])
            xdo(*args)

    return process, key


def wayland(root, env, spawn, launch, client, report, ime_client=None):
    # No inherited compositor, X display, input devices or desktop config.
    runtime = Path(env['XDG_RUNTIME_DIR'])
    config = root / 'sway.conf'
    config.write_text('xwayland disable\noutput * resolution 1280x900\n'
                      'seat seat0 fallback true\nfocus_follows_mouse no\ndefault_border none\n')
    env.update(WLR_BACKENDS='headless', WLR_RENDERER='pixman', WLR_HEADLESS_OUTPUTS='1',
               WLR_LIBINPUT_NO_DEVICES='1')
    server = spawn('sway', ['sway', '--unsupported-gpu', '-c', str(config)],
                   stdout=subprocess.DEVNULL)

    def socket(pattern):
        return wait_for(server, pattern, lambda: next(
            (p for p in runtime.glob(pattern) if p.is_socket()), None))

    env['WAYLAND_DISPLAY'] = socket('wayland-*').name
    env['SWAYSOCK'] = str(socket('sway-ipc.*.sock'))

    # Use the same physical positions as Xvfb. Send evdev codes on Wayland,
    # including real modifier transitions and key-up on the same device.
    names = {code: f'FK{code - 178}' if code < 203 else f'I{code}' for code in SPECIAL.values()}
    overrides = ''.join(f'  replace key <{names[code]}> {{ [ {symbol} ] }};\n'
                        for symbol, code in SPECIAL.items())
    keymap = root / 'keyboard.xkb'
    keymap.write_text('xkb_keymap {\n'
                      ' xkb_keycodes { include "evdev+aliases(qwerty)" };\n'
                      ' xkb_types { include "complete" };\n'
                      ' xkb_compatibility { include "complete" };\n'
                      ' xkb_symbols { include "pc+us+inet(evdev)"\n' + overrides + ' };\n};\n')
    codes = {**PASTE_CODES, 'e': 18, 'c': 46, 'apostrophe': 40, 'alt': 56,
             'Caps_Lock': 58, 'Print': 99, 'Pause': 119, 'Menu': 127}
    codes.update({name: code - 8 for name, code in SPECIAL.items()})
    client = client.resolve(strict=True)
    report.update(keyboard_sha256=digest(client), keymap_sha256=digest(keymap))
    keyboard = spawn('keyboard', [str(client), '--stream', str(keymap)],
                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

    def ack(expected):
        if (not select.select([keyboard.stdout], [], [], 5)[0]
                or keyboard.stdout.readline().strip() != expected):
            raise RuntimeError(f'virtual keyboard failed waiting for {expected}, see keyboard.log')

    def send(symbol, pressed):
        keyboard.stdin.write(f'{codes[symbol]} {int(pressed)}\n')
        keyboard.stdin.flush()
        ack('ok')

    ack('ready')
    if ime_client:
        ime_client = ime_client.resolve(strict=True)
        report['ime_sha256'] = digest(ime_client)
        env['GTK_IM_MODULE'] = 'wayland'
        control = root / 'pty/ime'
        control.mkdir()
        ime = spawn('ime', [str(ime_client), str(control)], stdout=subprocess.DEVNULL)
        wait_for(ime, 'Wayland input method', (control / 'connected').exists)
    process = spawn('app', launch, stdout=subprocess.DEVNULL)

    def focused():
        tree = subprocess.check_output(['swaymsg', '-r', '-t', 'get_tree'], env=env, timeout=5)
        todo = [json.loads(tree)]
        while todo:
            node = todo.pop()
            if node.get('focused') and node.get('pid') == process.pid:
                return node.get('shell') == 'xdg_shell'
            todo.extend(node.get('nodes', []))
            todo.extend(node.get('floating_nodes', []))
        return False

    wait_for(process, 'focused native Wayland window', focused, timeout=30)

    def key(*symbols, wait_repeat=None, burst=False):
        if not focused():
            raise AssertionError('frontend lost input focus')
        if symbols == ('ime',) and ime_client:
            (control / 'start').touch(exist_ok=False)
            wait_for(ime, 'Wayland IME commit', (control / 'committed').exists, timeout=10)
            if ime.wait(timeout=5) != 0:
                raise RuntimeError('input method failed, see ime.log')
            return
        for combo in symbols:
            keys = combo.split('+')
            for symbol in keys:
                send(symbol, True)
            try:
                if wait_repeat:
                    wait_repeat()
                elif not burst:
                    time.sleep(.04)
            finally:
                for symbol in reversed(keys):
                    send(symbol, False)

    return process, key


def seed_clipboard(env, spawn, marker):
    if 'WAYLAND_DISPLAY' in env:
        write = ['wl-copy', '--foreground', '--type', 'text/plain']
        read = ['wl-paste', '--no-newline', '--type', 'text/plain']
    else:
        write = ['xclip', '-selection', 'clipboard', '-in', '-quiet']
        read = ['xclip', '-selection', 'clipboard', '-out']
    owner = spawn('clipboard', write, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
    owner.stdin.write(marker)
    owner.stdin.close()

    def received():
        result = subprocess.run(read, env=env, capture_output=True, timeout=3)
        return result.returncode == 0 and result.stdout == marker

    wait_for(owner, 'private clipboard', received)
    return owner


def run(args, state):
    os.umask(0o077)
    root = args.output.resolve()
    root.mkdir(mode=0o700)
    binary = args.binary.resolve(strict=True)
    backend = 'wayland' if args.wayland_keyboard else 'x11'
    env = dict(PATH=os.environ['PATH'], LANG='C.UTF-8', SHELL='/bin/sh',
               JTERM_WORKSPACE_STATE_DIR=str(state),
               GDK_BACKEND=backend, GSK_RENDERER='cairo', GTK_A11Y='none',
               GSETTINGS_BACKEND='memory', GIO_USE_VFS='local', WINIT_UNIX_BACKEND=backend,
               ICED_BACKEND='tiny-skia', LIBGL_ALWAYS_SOFTWARE='1', LP_NUM_THREADS='2')
    for name in ('HOME', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_STATE_HOME',
                 'XDG_CACHE_HOME', 'XDG_RUNTIME_DIR'):
        directory = (state if name == 'XDG_RUNTIME_DIR' else root) / name
        directory.mkdir()
        env[name] = str(directory)

    if args.app in ('ember', 'frost'):
        # Exercise winit's compose handling. Otherwise Xlib can intercept the
        # sequence and bypass the XKB path that owns the physical key release.
        (root / 'HOME/.XCompose').write_text('<dead_cedilla> <s> : "ş"\n')
        (root / 'XDG_CONFIG_HOME/XCompose').write_text(
            '<dead_acute> <a> : "á"\n<dead_acute> <A> : "Á"\n'
            '<Multi_key> <apostrophe> <e> : "é"\n')

    # The PTY's query reply is the barrier before each set of native key events.
    suites = ['ime'] if args.wayland_ime else ([args.suite] if args.suite else SUITES)
    cases = vectors(suites, args.app)
    destination = root / 'pty'
    destination.mkdir()
    command = [sys.executable, '-B', str(Path(__file__).resolve()), 'witness',
               str(destination), args.app, args.mode, backend, *suites]
    shell = root / 'fixture-shell'
    shell.write_text('#!/bin/sh\nexec ' + shlex.join(command) + '\n')
    shell.chmod(0o700)
    config = root / 'XDG_CONFIG_HOME' / args.app / 'config.toml'
    config.parent.mkdir()
    launch = [str(binary)]
    if args.app in ('anvil', 'forge'):
        settings = 'shell="/bin/sh"\n'
        launch += ['--no-restore', '--mode', args.mode, '--execute', str(shell)]
    else:
        settings = f'shell={json.dumps(str(shell))}\nrestore_session=false\n'
        if args.app == 'ember':
            settings += 'app_renderer="glow"\n'
    settings += f'terminal_mode="{args.mode}"\n'
    config.write_text(settings + 'eva_companion_enabled=false\nascii_organism_enabled=false\n')
    if args.suite == 'layout' and args.app in ('ember', 'frost'):
        # Let the layout protocol cases reach the PTY even where the host
        # defaults to physical Ctrl+Shift+C on a non-Latin layout.
        config.with_name('keybindings.toml').write_text(
            '"ctrl+shift+c" = "none"\n"ctrl+shift+ф" = "terminal:clear"\n'
            '"ctrl+shift+a" = "terminal:send_eof"\n')
    report = {'app': args.app, 'binary_sha256': digest(binary), 'status': 'failed',
              'display': 'private Sway' if args.wayland_keyboard else 'private Xvfb',
              'mode': args.mode, 'passed': [],
              'vector_sha256': {s: digest(Path(__file__) if s in LOCAL_SUITES else ORACLES / f'keyboard_{s}.py')
                                for s in suites}}
    children = []

    def spawn(name, argv, **kwargs):
        with (root / f'{name}.log').open('wb') as log:
            child = subprocess.Popen(argv, cwd=root, env=env, stderr=log, **kwargs)
        children.append(child)
        return child

    try:
        # A frontend normally launches a detached host which outlives its GUI.
        # Own it here so failed probes also stop and reap the private host.
        host = spawn('host', [str(binary), '--jterm-session-host'], stdout=subprocess.DEVNULL)
        wait_for(host, 'private session host', (state / 'run/host.sock').is_socket)
        if args.wayland_keyboard:
            process, key = wayland(root, env, spawn, launch, args.wayland_keyboard, report,
                                   args.wayland_ime)
        else:
            process, key = x11(env, spawn, launch)
        if 'plain_release' in suites or 'paste' in suites:
            seed_clipboard(env, spawn, PASTE_TEXT if 'paste' in suites else b'jterm-private-clipboard')
        drive(process, destination, cases, key, report, env, spawn)
        if host.poll() is not None:
            raise RuntimeError('private session host exited during the test')
        if digest(binary) != report['binary_sha256']:
            raise RuntimeError('frontend binary changed during the test')
        report['status'] = 'passed'
        print(json.dumps(report))
    finally:
        for child in reversed(children):
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
        (root / 'report.json').write_text(json.dumps(report, indent=2) + '\n')


if __name__ == '__main__':
    if sys.argv[1:2] == ['witness']:
        runpy.run_path(str(ORACLES / 'keyboard_protocol.py'))['witness'](
            Path(sys.argv[2]), physical_modifiers=True, cases=vectors(sys.argv[6:], sys.argv[3]),
            profile=f'{sys.argv[3]} {sys.argv[4]} / {sys.argv[5]}',
            oracle_source=Path(__file__), wait_for_expected=True)
        sys.exit(0)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('app', choices=('anvil', 'forge', 'ember', 'frost'))
    parser.add_argument('binary', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--wayland-keyboard', type=Path, metavar='CLIENT',
                        help='run under headless Sway with the built native-keyboard client')
    parser.add_argument('--mode', choices=PRESENTATIONS, default='block')
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument('--suite', choices=(*SUITES, 'layout', 'paste', 'paste-refusal'))
    selection.add_argument('--wayland-ime', type=Path, metavar='CLIENT',
                           help='test preedit and commit with the built native-ime-client')
    args = parser.parse_args()
    if args.wayland_ime and not args.wayland_keyboard:
        parser.error('--wayland-ime requires --wayland-keyboard')
    if args.suite == 'layout' and args.wayland_keyboard:
        parser.error('layout switching uses setxkbmap and requires X11')
    # Keep the host socket under the short, private state path even if the
    # caller's evidence directory exceeds the Unix socket path limit.
    with tempfile.TemporaryDirectory(prefix='jtk-', dir='/tmp') as state:
        run(args, Path(state))
