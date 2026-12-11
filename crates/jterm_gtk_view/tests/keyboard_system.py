#!/usr/bin/env python3
"""Kitty PrintScreen, Pause and Menu vectors for the foreground PTY witness."""
import argparse
from pathlib import Path
import runpy

BASE = runpy.run_path(str(Path(__file__).with_name('keyboard_protocol.py')))
save = BASE['save']
CASES = []
for flags in (3, 1, 2, 4, 8, 31):
    expected = bytearray()
    for code in (57361, 57362, 57363):
        legacy_menu = code == 57363 and not flags & (1 | 2 | 8)
        wire_code, trailer = (29, '~') if legacy_menu else (code, 'u')
        expected.extend(f'\x1b[{wire_code}{trailer}'.encode())
        if flags & 2:
            expected.extend(f'\x1b[{wire_code};1:3{trailer}'.encode())
    keys = ['Print', 'Pause', 'Menu']
    if not flags & 8:
        keys.append('ctrl+Menu')
        code, trailer = (29, '~') if not flags & (1 | 2 | 8) else (57363, 'u')
        expected.extend(f'\x1b[{code};5{trailer}'.encode())
        if flags & 2:
            expected.extend(f'\x1b[{code};5:3{trailer}'.encode())
    CASES.append(dict(id=f'system-keys-flags-{flags}',
                      setup=f'\x1b[={flags};1u'.encode(), reply=f'\x1b[?{flags}u'.encode(),
                      keys=keys, expected=bytes(expected)))
for flags in (0, 16):
    CASES.append(dict(id=f'system-keys-legacy-{flags}',
                      setup=f'\x1b[={flags};1u'.encode(), reply=f'\x1b[?{flags}u'.encode(),
                      keys=['Print', 'Pause', 'Menu'], expected=b''))

if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=['witness'])
    parser.add_argument('directory', type=Path)
    parser.add_argument('--physical-modifiers', action='store_true')
    args = parser.parse_args()
    BASE['witness'](args.directory, args.physical_modifiers,
                    cases=CASES, oracle_source=Path(__file__))
