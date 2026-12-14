#!/usr/bin/env python3
"""Literal Hosted keyboard vectors for a real GTK terminal and foreground PTY."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import select
import shlex
import subprocess
import sys
import termios
import time
import tty


CASES = [
    dict(id='legacy', setup=b'\x1b[=0;1u', reply=b'\x1b[?0u',
         keys=['Escape', 'Tab', 'ctrl+i', 'alt+x', 'F8', 'ctrl+shift+F8', 'z'],
         expected=b'\x1b\t\t\x1bx\x1b[19~\x1b[19;6~z'),
    dict(id='push-disambiguation', setup=b'\x1b[>1u', reply=b'\x1b[?1u',
         keys=['shift+Return', 'Escape', 'ctrl+i', 'alt+x', 'F8', 'ctrl+shift+F8', 'q'],
         expected=b'\x1b[13;2u\x1b[27u\x1b[105;5u\x1b[120;3u\x1b[19~\x1b[19;6~q'),
    dict(id='push-events-repeat', setup=b'\x1b[>11u', reply=b'\x1b[?11u', keys=[], hold='a'),
    dict(id='pop-to-disambiguation', setup=b'\x1b[<u', reply=b'\x1b[?1u',
         keys=['ctrl+i'], expected=b'\x1b[105;5u'),
    dict(id='alternate-default', setup=b'\x1b[?1049h', reply=b'\x1b[?0u', keys=['Tab'], expected=b'\t'),
    dict(id='alternate-events', setup=b'\x1b[>11u', reply=b'\x1b[?11u', keys=['a'],
         expected=b'\x1b[97u\x1b[97;1:3u'),
    dict(id='primary-restored', setup=b'\x1b[?1049l', reply=b'\x1b[?1u', keys=['Escape'], expected=b'\x1b[27u'),
    # Hosted native reporting clears the alternate keyboard context on exit.
    dict(id='alternate-retired', setup=b'\x1b[?1049h', reply=b'\x1b[?0u', keys=['Tab'], expected=b'\t'),
    dict(id='primary-pop', setup=b'\x1b[?1049l\x1b[<u', reply=b'\x1b[?0u', keys=['Escape'], expected=b'\x1b'),
    dict(id='event-only-punctuation', setup=b'\x1b[=2;1u', reply=b'\x1b[?2u',
         keys=['ctrl+comma', 'ctrl+period', 'ctrl+shift+comma'],
         expected=b',\x1b[44;5:3u.\x1b[46;5:3u<\x1b[44;6:3u'),
    dict(id='disambiguation-caps-lock', setup=b'\x1b[=1;1u', reply=b'\x1b[?1u',
         keys=['Caps_Lock', 'F8', 'z', 'Caps_Lock'], expected=b'\x1b[19;65~Z'),
    dict(id='event-only-caps-lock', setup=b'\x1b[=2;1u', reply=b'\x1b[?2u',
         keys=['Caps_Lock', 'ctrl+comma', 'F8', 'Caps_Lock'],
         expected=b'\x1b[44;69u\x1b[44;69:3u\x1b[19;65~\x1b[19;65:3~'),
    dict(id='alternate-only-functional-locks', setup=b'\x1b[?1h\x1b[=4;1u', reply=b'\x1b[?4u',
         keys=['Up', 'F1', 'Caps_Lock', 'Up', 'F1', 'F8', 'KP_Home', 'Tab', 'Escape',
               'Return', 'BackSpace', 'Caps_Lock', 'Up', 'F1'],
         expected=b'\x1bOA\x1bOP\x1b[1;65A\x1b[1;65P\x1b[19;65~\x1b[1;65H\t\x1b\r\x7f\x1bOA\x1bOP'),
    dict(id='alternate-only-normal-cursor', setup=b'\x1b[?1l\x1b[=4;1u', reply=b'\x1b[?4u',
         keys=['Up', 'F1', 'shift+F3', 'alt+F3', 'ctrl+F3'],
         expected=b'\x1b[A\x1bOP\x1b[13;2~\x1b[13;3~\x1b[13;5~'),
    dict(id='associated-text', setup=b'\x1b[=26;1u', reply=b'\x1b[?26u', keys=['a'],
         expected=b'\x1b[97;;97u\x1b[97;1:3u'),
    dict(id='alternate-key-text', setup=b'\x1b[=63;1u', reply=b'\x1b[?31u', keys=[], physical_shift_a=True,
         expected=b'\x1b[97:65;2;65u\x1b[97:65;2:3u'),
    dict(id='unsupported-mask', setup=b'\x1b[=64;1u', reply=b'\x1b[?0u', keys=[], expected=b''),
    # Set a nonzero oldest state so both rejecting an overflowing push and
    # retaining an unbounded stack differ from the documented drop-oldest rule.
    dict(id='bounded-stack', setup=b'\x1b[=8;1u' + b'\x1b[>1u' * 33 + b'\x1b[<32u',
         reply=b'\x1b[?1u', keys=[], expected=b''),
    dict(id='stack-underflow', setup=b'\x1b[<u', reply=b'\x1b[?0u', keys=['Tab'], expected=b'\t'),
    dict(id='before-ris', setup=b'\x1b[>1u', reply=b'\x1b[?1u', keys=['Escape'], expected=b'\x1b[27u'),
    dict(id='ris-restores-legacy', setup=b'\x1bc', reply=b'\x1b[?0u', keys=['Escape'], expected=b'\x1b'),
]


def save(path, value):
    pending = path.with_suffix('.tmp')
    pending.write_text(json.dumps(value, indent=2, sort_keys=True) + '\n')
    pending.replace(path)


def read_until_quiet(timeout=8, quiet=.2, *, minimum=0, release=b''):
    result = bytearray()
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        # A software-rendered frontend may need multiple frames to drain a
        # burst of XTEST events. Still collect trailing bytes after the last
        # expected record so a duplicate press or release fails the comparison.
        waiting = len(result) < minimum or release not in result
        delay = max(0, deadline - time.monotonic()) if waiting else quiet
        if not select.select([0], [], [], delay)[0]:
            return bytes(result)
        data = os.read(0, 4096)
        if not data:
            raise RuntimeError('the foreground PTY closed during keyboard capture')
        result.extend(data)
    raise TimeoutError('keyboard input did not reach a quiet record boundary')


def witness(root, physical_modifiers=False, *, cases=None, oracle_source=None,
            wait_for_expected=False, profile='Hosted native GTK reporting'):
    original = termios.tcgetattr(0)
    state = root / 'state.json'
    records = []
    cases = CASES if cases is None else cases
    oracle_sha256 = hashlib.sha256(Path(oracle_source or __file__).read_bytes()).hexdigest()
    try:
        tty.setraw(0)
        if physical_modifiers:
            save(root / 'pty.json', {'pid': os.getpid(), 'pgrp': os.getpgrp(),
                                     'foreground_pgrp': os.tcgetpgrp(0)})
            os.write(1, b'keyboard-protocol-ready\r\n')
        for number, case in enumerate(cases):
            record = {'case': number, 'id': case['id'], 'setup_hex': case['setup'].hex(),
                      'expected_query_hex': case['reply'].hex(), 'oracle_sha256': oracle_sha256, 'status': 'failed'}
            try:
                os.write(1, case['setup'] + b'\x1b[?u')
                answer = bytearray()
                deadline = time.monotonic() + 8
                while len(answer) < len(case['reply']):
                    if time.monotonic() >= deadline or not select.select([0], [], [], .1)[0]:
                        if time.monotonic() >= deadline:
                            raise TimeoutError('the keyboard mode query was not answered')
                        continue
                    answer.extend(os.read(0, 256))
                record['actual_query_hex'] = bytes(answer).hex()
                assert bytes(answer) == case['reply'], (case['id'], case['reply'], bytes(answer))
                save(state, {'case': number, 'status': 'ready'})
                if 'on_ready' in case:
                    case['on_ready'](root, record)
                prefix = b''
                if case.get('hold'):
                    press, repeat, release = case.get('repeat_records',
                        (b'\x1b[97u', b'\x1b[97;1:2u', b'\x1b[97;1:3u'))
                    if wait_for_expected:
                        # The compositor and the GUI may start repeat at different
                        # times. Authorize key-up only after a real PTY repeat.
                        deadline = time.monotonic() + 8
                        expected = press + repeat
                        while len(prefix) < len(expected):
                            left = deadline - time.monotonic()
                            if left <= 0 or not select.select([0], [], [], left)[0]:
                                raise TimeoutError(f'no key repeat after {prefix!r}')
                            data = os.read(0, len(expected) - len(prefix))
                            if not data:
                                raise RuntimeError('PTY closed while waiting for key repeat')
                            prefix += data
                        if prefix != expected:
                            raise AssertionError((expected, prefix))
                        save(root / f'repeat-{number:02d}.json', {'prefix': prefix.hex()})
                deadline = time.monotonic() + 10
                while True:
                    sent = root / 'sent.json'
                    if sent.exists() and json.loads(sent.read_text()).get('case') == number:
                        break
                    if time.monotonic() >= deadline:
                        raise TimeoutError('the native keyboard controller did not submit the case')
                    time.sleep(.02)
                if case.get('hold'):
                    actual = prefix + read_until_quiet(release=release if wait_for_expected else b'')
                    record['actual_input_hex'] = actual.hex()
                    record['expected_grammar'] = 'one press, one or more repeat records, one release; no extra text'
                    assert re.fullmatch(re.escape(press) + b'(?:' + re.escape(repeat) + b')+' + re.escape(release), actual), actual
                    record['repeat_count'] = actual.count(repeat) - int(press == repeat)
                else:
                    expected = case['expected']
                    if physical_modifiers and case.get('physical_shift_a'):
                        expected = b'\x1b[57441;2u' + expected + b'\x1b[57441;1:3u'
                    actual = read_until_quiet(minimum=len(expected) if wait_for_expected else 0)
                    record['actual_input_hex'] = actual.hex()
                    record['expected_input_hex'] = expected.hex()
                    assert actual == expected, (case['id'], expected, actual)
                record['status'] = 'passed'
            except Exception as error:
                record['error'] = str(error)
                save(root / f'case-{number:02d}.json', record)
                save(state, {'case': number, 'status': 'failed', 'error': str(error)})
                raise
            records.append(record)
            save(root / f'case-{number:02d}.json', record)
        save(root / 'result.json', {'case_id': 'JTC-IN-001', 'profile': profile,
                                    'keyboard_mask': 31, 'stack_limit': 32, 'overflow': 'drop oldest',
                                    'oracle_sha256': oracle_sha256,
                                    'witness_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                                    'status': 'passed', 'cases': records})
    finally:
        os.write(1, b'\x1b[?1049l\x1b[=0;1u\x1bc\r\nkeyboard-protocol-finished\r\n')
        termios.tcsetattr(0, termios.TCSANOW, original)


PHYSICAL_CAPS_CASES = {
    "disambiguation-caps-lock": "caps-text",
    "event-only-caps-lock": "caps-punct",
    "alternate-only-functional-locks": "caps-alternate",
}


def physical_keyboard_case(case_id, combo=None):
    if combo is None and case_id in PHYSICAL_CAPS_CASES:
        return [PHYSICAL_CAPS_CASES[case_id], "none"]
    if case_id == "event-only-punctuation" and combo == "ctrl+shift+comma":
        return ["51", "ctrl-shift"]  # US evdev KEY_COMMA
    return None


def exercise(root, command, key, wait_for, keyboard_client, environment, *, physical_modifier_keys=False):
    destination = root / 'keyboard-protocol'
    destination.mkdir()
    invocation = ['/usr/bin/python3', str(Path(__file__).resolve()), 'witness', str(destination)]
    command(shlex.join(invocation))
    for number, case in enumerate(CASES):
        def ready():
            state = destination / 'state.json'
            if not state.exists():
                return False
            value = json.loads(state.read_text())
            if value.get('status') == 'failed':
                raise AssertionError(value)
            return value if value == {'case': number, 'status': 'ready'} else False
        wait_for(f"keyboard protocol {case['id']} mode/query boundary", ready)
        def send_physical(args):
            result = subprocess.run([str(keyboard_client), *args], env=environment,
                                    capture_output=True, text=True, timeout=8)
            (destination / f"{case['id']}-physical.log").write_text(result.stdout + result.stderr)
            result.check_returncode()

        full_case = physical_keyboard_case(case["id"]) if physical_modifier_keys else None
        if full_case:
            send_physical(full_case)
        for combo in (() if full_case else case['keys']):
            physical = physical_keyboard_case(case["id"], combo) if physical_modifier_keys else None
            if physical:
                send_physical(physical)
                continue
            *modifiers, symbol = combo.split('+')
            sequence = []
            for modifier in modifiers:
                sequence.extend(['-M', modifier])
            sequence.extend(['-k', symbol])
            for modifier in reversed(modifiers):
                sequence.extend(['-m', modifier])
            key(*sequence)
        if case.get('hold'):
            key('-P', case['hold'], '-s', '900', '-p', case['hold'])
        if case.get('physical_shift_a'):
            result = subprocess.run([str(keyboard_client), '30', 'shift'], env=environment, capture_output=True, text=True)
            (destination / 'physical-keymap.log').write_text(result.stdout + result.stderr)
            result.check_returncode()
        save(destination / 'sent.json', {'case': number})
        result = destination / f'case-{number:02d}.json'
        wait_for(f"keyboard protocol {case['id']} exact input", result.exists)
        observed = json.loads(result.read_text())
        assert observed['status'] == 'passed', observed
    wait_for('complete native keyboard protocol receipt', (destination / 'result.json').exists)
    print('JTC-IN-001 native GTK keyboard passed: literal legacy/modifier bytes, negotiated repeat/release, stack overflow, screen isolation and reset', flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=['witness'])
    parser.add_argument('directory', type=Path)
    parser.add_argument('--physical-modifiers', action='store_true',
                        help='expect separate press and release reports for the physical Shift key')
    args = parser.parse_args()
    witness(args.directory, args.physical_modifiers)
