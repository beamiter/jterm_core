#!/usr/bin/env python3
"""Extended Kitty function-key vectors using the existing foreground PTY witness."""
import argparse
from pathlib import Path
import runpy

BASE = runpy.run_path(str(Path(__file__).with_name('keyboard_protocol.py')))
save = BASE['save']
CASES = []
for flags in (3, 1, 2, 4, 8, 31):
    keys = ['F13', 'F20', 'F35']
    expected = bytearray()
    for number in (13, 20, 35):
        code = 57363 + number
        expected.extend(f'\x1b[{code}u'.encode())
        if flags & 2:
            expected.extend(f'\x1b[{code};1:3u'.encode())
    if not flags & 8:
        keys.append('ctrl+F13')
        expected.extend(b'\x1b[57376;5u')
        if flags & 2:
            expected.extend(b'\x1b[57376;5:3u')
    CASES.append(dict(id=f'extended-functions-flags-{flags}',
                      setup=f'\x1b[={flags};1u'.encode(), reply=f'\x1b[?{flags}u'.encode(),
                      keys=keys, expected=bytes(expected)))

CASES.append(dict(id='all-extended-physical-symbols', setup=b'\x1b[=3;1u', reply=b'\x1b[?3u',
                  keys=[f'F{number}' for number in range(13, 36)],
                  expected=b''.join(f'\x1b[{57363+number}u\x1b[{57363+number};1:3u'.encode()
                                    for number in range(13, 36))))

for flags in (0, 16):
    CASES.append(dict(id=f'extended-functions-legacy-{flags}',
                      setup=f'\x1b[={flags};1u'.encode(), reply=f'\x1b[?{flags}u'.encode(),
                      keys=['F13', 'F20', 'F35'], expected=b''))

if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=['witness'])
    parser.add_argument('directory', type=Path)
    parser.add_argument('--physical-modifiers', action='store_true')
    args = parser.parse_args()
    BASE['witness'](args.directory, args.physical_modifiers,
                    cases=CASES, oracle_source=Path(__file__))
