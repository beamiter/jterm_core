#!/usr/bin/env python3
"""Plain text key releases, text repeats and composition boundaries."""
import argparse
from pathlib import Path
import runpy

BASE = runpy.run_path(str(Path(__file__).with_name('keyboard_protocol.py')))
save = BASE['save']
CASES = []
for flags in (2,3,6,7):
    alternate = ':65' if flags & 4 else ''
    CASES.append(dict(id=f'plain-text-events-{flags}',setup=f'\x1b[={flags};1u'.encode(),
                      reply=f'\x1b[?{flags}u'.encode(),keys=['a','shift+a'],
                      expected=b'a\x1b[97;1:3uA'+f'\x1b[97{alternate};2:3u'.encode()))
CASES += [
    dict(id='caps-text-release',setup=b'\x1b[=2;1u',reply=b'\x1b[?2u',
         keys=['Caps_Lock','a','Caps_Lock'],expected=b'A\x1b[97;65:3u'),
    dict(id='ctrl-alt-routing',setup=b'\x1b[=3;1u',reply=b'\x1b[?3u',
         keys=['ctrl+a','alt+a','ctrl+alt+a'],
         expected=b'\x1b[97;5u\x1b[97;5:3u\x1b[97;3u\x1b[97;3:3u\x1b[97;7u\x1b[97;7:3u'),
    dict(id='text-repeat-stays-text',setup=b'\x1b[=2;1u',reply=b'\x1b[?2u',keys=[],hold='a',
         repeat_records=(b'a',b'a',b'\x1b[97;1:3u')),
    dict(id='compose-no-physical-release',setup=b'\x1b[=3;1u',reply=b'\x1b[?3u',
         keys=['Multi_key','apostrophe','e'],expected='é'.encode()),
    dict(id='unnegotiated-text',setup=b'\x1b[=0;1u',reply=b'\x1b[?0u',keys=['a'],expected=b'a'),
]
if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode',choices=['witness']);parser.add_argument('directory',type=Path)
    parser.add_argument('--physical-modifiers',action='store_true');args=parser.parse_args()
    BASE['witness'](args.directory,args.physical_modifiers,cases=CASES,oracle_source=Path(__file__))
