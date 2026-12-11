#!/usr/bin/env python3
"""Private X11 Russian/US layout vectors using the existing PTY witness."""
import argparse
from pathlib import Path
import runpy


BASE = runpy.run_path(str(Path(__file__).with_name('keyboard_protocol.py')))
save = BASE['save']
CASES = [
    dict(id='ru-event-only-pc101', x11_layout='ru', setup=b'\x1b[=2;1u', reply=b'\x1b[?2u',
         keys=['ctrl+Cyrillic_es', 'alt+Cyrillic_ef', 'ctrl+alt+Cyrillic_es',
               'ctrl+shift+Cyrillic_es'],
         expected=b'\x03\x1b[1089;5:3u\x1ba\x1b[1092;3:3u\x1b\x03\x1b[1089;7:3u'
                  b'\x1b[1089;6u\x1b[1089;6:3u'),
    dict(id='ru-disambiguation', x11_layout='ru', setup=b'\x1b[=3;1u', reply=b'\x1b[?3u',
         keys=['ctrl+Cyrillic_es'], expected=b'\x1b[1089;5u\x1b[1089;5:3u'),
    dict(id='ru-alternate-only', x11_layout='ru', setup=b'\x1b[=4;1u', reply=b'\x1b[?4u',
         keys=['ctrl+Cyrillic_es', 'ctrl+shift+Cyrillic_es'],
         expected=b'\x1b[1089::99;5u\x1b[1089:1057:99;6u'),
    dict(id='ru-events-and-alternates', x11_layout='ru', setup=b'\x1b[=6;1u', reply=b'\x1b[?6u',
         keys=['ctrl+Cyrillic_es'], expected=b'\x1b[1089::99;5u\x1b[1089::99;5:3u'),
    dict(id='us-event-only-restored', x11_layout='us', setup=b'\x1b[=2;1u', reply=b'\x1b[?2u',
         keys=['ctrl+c'], expected=b'\x03\x1b[99;5:3u'),
]


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=['witness'])
    parser.add_argument('directory', type=Path)
    parser.add_argument('--physical-modifiers', action='store_true')
    args = parser.parse_args()
    BASE['witness'](args.directory, args.physical_modifiers,
                    cases=CASES, oracle_source=Path(__file__))
