#!/usr/bin/env python3
"""Literal OSC52 probes; desktop clipboard access remains in the controller."""
import argparse
import base64
import json
import os
from pathlib import Path
import select
import shlex
import subprocess
import termios
import time
import tty

SENTINEL = b'private-clipboard-secret-5271'
WRITE = 'osc52-selected-界'.encode()

def save(path, value):
    tmp = path.with_suffix('.tmp')
    tmp.write_text(json.dumps(value, indent=2) + '\n')
    tmp.replace(path)

def packets():
    return [('valid-write', b'\x1b]52;c;' + base64.b64encode(WRITE) + b'\x07'),
            ('read-bel', b'\x1b]52;c;?\x07'),
            ('read-st', b'\x1b]52;p;?\x1b\\'),
            ('malformed-write', b'\x1b]52;c;@@invalid@@\x07'),
            ('invalid-utf8', b'\x1b]52;c;/w==\x07'),
            ('unsafe-control', b'\x1b]52;c;Gx==\x07'),
            ('unsafe-bidi', b'\x1b]52;c;4oCu\x07'),
            ('oversize-write', b'\x1b]52;c;' + base64.b64encode(b'X' * (102400 + 1)) + b'\x1b\\'),
            ('following-query', b'\x1b]52;c;?\x07')]

def child(root):
    previous = termios.tcgetattr(0)
    try:
        tty.setraw(0)
        for name, packet in packets():
            (root / (name + '-control.bin')).write_bytes(packet + b'\x1b[5n')
            remaining = memoryview(packet + b'\x1b[5n')
            while remaining:
                remaining = remaining[os.write(1, remaining):]
            result = bytearray()
            deadline = time.monotonic() + .6
            while time.monotonic() < deadline:
                if select.select([0], [], [], max(0, deadline - time.monotonic()))[0]:
                    result.extend(os.read(0, 4096))
            (root / (name + '-reply.bin')).write_bytes(result)
            save(root / (name + '-ready.json'), {'reply_hex': result.hex()})
            deadline = time.monotonic() + 8
            while not (root / (name + '-observed')).exists():
                if time.monotonic() > deadline:
                    raise TimeoutError(name)
                time.sleep(.01)
        (root / 'child-complete').touch()
    finally:
        termios.tcsetattr(0, termios.TCSANOW, previous)


def exercise(root, command, wait_for, env, spawn, opt_in, expect_supported):
    folder = root / 'osc52-policy'
    folder.mkdir()
    owner = spawn(['wl-copy', '--foreground', '--type', 'text/plain;charset=utf-8'],
                  'osc52-private-clipboard', env, subprocess.PIPE)
    owner.stdin.write(SENTINEL)
    owner.stdin.close()
    def clipboard():
        return subprocess.check_output(['wl-paste', '--no-newline'], env=env, timeout=5)
    wait_for('private clipboard sentinel', lambda: clipboard() == SENTINEL)
    command(shlex.join(['/usr/bin/python3', str(Path(__file__).resolve()), str(folder)]))
    cases = []
    for name, packet in packets():
        path = folder / (name + '-ready.json')
        wait_for('OSC52 ' + name, path.exists)
        reply = bytes.fromhex(json.loads(path.read_text())['reply_hex'])
        selected = clipboard()
        (folder / (name + '-selected.bin')).write_bytes(selected)
        # DSR is the independent literal continuity witness after every OSC.
        assert reply.endswith(b'\x1b[0n'), (name, reply)
        if expect_supported:
            expected_reply = (b'\x1b]52;c;\x1b\\' if 'read-' in name or name == 'following-query' else b'') + b'\x1b[0n'
            assert reply == expected_reply, (name, reply, expected_reply)
            assert selected == (WRITE if opt_in else SENTINEL), (name, selected)
        cases.append({'name': name, 'reply_hex': reply.hex(), 'selected_hex': selected.hex(),
                      'clipboard_unchanged': selected == SENTINEL, 'following_dsr': True})
        (folder / (name + '-observed')).touch()
    wait_for('OSC52 raw child completed', (folder / 'child-complete').exists)
    report = {'case_id': 'JTC-RES-001', 'write_opt_in_configured': opt_in,
              'valid_write_applied': bytes.fromhex(cases[0]['selected_hex']) == WRITE,
              'private_clipboard_leaked': any(SENTINEL in bytes.fromhex(c['reply_hex']) for c in cases),
              'cases': cases, 'scope': 'Wayland GTK ordinary explicit shared runtime'}
    report['expect_supported'] = expect_supported
    report['status'] = 'passed' if expect_supported else 'observed'
    save(root / 'osc52-policy-result.json', report)
    print(json.dumps(report), flush=True)

if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    child(parser.parse_args().root)
