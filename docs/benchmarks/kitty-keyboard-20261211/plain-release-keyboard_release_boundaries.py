import argparse,runpy
from pathlib import Path
BASE=runpy.run_path(str(Path(__file__).with_name('keyboard_protocol.py')))
save=BASE['save']
CASES=[
 dict(id='press-before-mode-retirement',setup=b'\x1b[=2;1u',reply=b'\x1b[?2u',keys=[],press_only='a',repeat_enabled=False,expected=b'a'),
 dict(id='release-after-mode-retirement',setup=b'\x1b[=0;1u\x1b[=2;1u',reply=b'\x1b[?2u',keys=[],release_only='a',expected=b''),
 dict(id='press-before-focus-retirement',setup=b'\x1b[=2;1u',reply=b'\x1b[?2u',keys=[],press_only='a',expected=b'a'),
 dict(id='release-after-focus-retirement',setup=b'',reply=b'\x1b[?2u',keys=[],focus_cycle=True,release_only='a',expected=b''),
]
if __name__=='__main__':
 p=argparse.ArgumentParser();p.add_argument('mode');p.add_argument('directory',type=Path);p.add_argument('--physical-modifiers',action='store_true');a=p.parse_args();BASE['witness'](a.directory,a.physical_modifiers,cases=CASES,oracle_source=Path(__file__))
