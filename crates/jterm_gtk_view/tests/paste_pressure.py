#!/usr/bin/env python3
"""Observe bounded native GTK paste records through actual clipboard and PTYs."""
import argparse
import array
import fcntl
import hashlib
import json
import os
from pathlib import Path
import select
import shlex
import subprocess
import sys
import termios
import time
import tty

PAYLOAD = 'native-paste-界\r\n'.encode() * 2800
OPEN = b'\x1b[200~'
CLOSE = b'\x1b[201~'
BODY = PAYLOAD.replace(b'\r\n', b'\r')
REPLIES = b'\x1b[0n' * 64


def save(path, value):
    pending = path.with_suffix('.tmp')
    pending.write_text(json.dumps(value, indent=2, sort_keys=True) + '\n')
    pending.replace(path)


def read_exact(count, timeout):
    result = bytearray()
    deadline = time.monotonic() + timeout
    while len(result) < count:
        if not select.select([0], [], [], max(0, deadline - time.monotonic()))[0]:
            raise TimeoutError(f'PTY record stopped at {len(result)}/{count} bytes')
        data = os.read(0, min(4096, count - len(result)))
        if not data:
            raise EOFError('the fixture PTY closed')
        result.extend(data)
    return bytes(result)


def drain_quiet(quiet=.25):
    result = bytearray()
    while select.select([0], [], [], quiet)[0]:
        data = os.read(0, 4096)
        if not data:
            break
        result.extend(data)
    return bytes(result)


def witness_a(root, mode):
    previous = termios.tcgetattr(0)
    record = {'mode': mode, 'status': 'failed', 'payload_bytes': len(PAYLOAD),
              'expected_stream_bytes': len(OPEN + BODY + CLOSE + REPLIES)}
    received = bytearray()
    try:
        tty.setraw(0)
        os.write(1, b'\x1b[?2004h\r\npaste-a-ready\r\n')
        received.extend(read_exact(4096 if mode == 'complete' else 1, 10))
        os.write(1, b'\x1b[5n' * 64)
        time.sleep(.15)
        pending = array.array('i', [0])
        fcntl.ioctl(0, termios.TIOCINQ, pending, True)
        save(root / 'blocked.json', {'prefix_read': len(received), 'kernel_waiting_bytes': pending[0],
                                     'received_at_ns': time.monotonic_ns()})
        deadline = time.monotonic() + 12
        while not (root / 'release-a').exists():
            if time.monotonic() >= deadline:
                raise TimeoutError('the controller did not release the stopped reader')
            time.sleep(.01)
        if mode == 'complete':
            received.extend(read_exact(record['expected_stream_bytes'] - len(received), 8))
            received.extend(drain_quiet(.15))
            assert bytes(received) == OPEN + BODY + CLOSE + REPLIES, 'paste body or ordered reply changed'
            record.update(logical_record_complete=True, closure_complete=True, replies_after_closer=64)
        else:
            received.extend(drain_quiet())
            stream = bytes(received)
            assert stream.startswith(OPEN)
            boundary = stream.find(b'\x1b', len(OPEN))
            body = stream[len(OPEN):] if boundary < 0 else stream[len(OPEN):boundary]
            closer = b'' if boundary < 0 else stream[boundary:]
            assert BODY.startswith(body) and len(body) < len(BODY), 'cancelled body was spliced or completed'
            assert CLOSE.startswith(closer), 'reply or new input entered the cancelled paste'
            assert b'JTC_REJECT_AFTER_TIMEOUT' not in stream
            record.update(logical_record_complete=False, closure_complete=closer == CLOSE,
                          body_prefix_bytes=len(body), closer_prefix_hex=closer.hex(), rejected_input_absent=True)
        record['status'] = 'passed'
    except Exception as error:
        record['error'] = str(error)
        raise
    finally:
        (root / 'a-wire.bin').write_bytes(received)
        record['wire_sha256'] = hashlib.sha256(received).hexdigest()
        record['wire_bytes'] = len(received)
        save(root / 'a-result.json', record)
        os.write(1, b'\x1b[?2004l\r\npaste-a-finished\r\n')
        termios.tcsetattr(0, termios.TCSANOW, previous)


def witness_b(root):
    previous = termios.tcgetattr(0)
    data = bytearray()
    try:
        tty.setraw(0)
        os.write(1, b'\r\npaste-b-ready\r\n')
        deadline = time.monotonic() + 15
        while not (root / 'finish-b').exists():
            if time.monotonic() >= deadline:
                raise TimeoutError('the controller did not complete session B')
            if select.select([0], [], [], .02)[0]:
                data.extend(os.read(0, 4096))
                save(root / 'b-progress.json', {'input_hex': bytes(data).hex()})
        data.extend(drain_quiet(.15))
        save(root / 'b-result.json', {'status': 'captured', 'input_hex': bytes(data).hex()})
    finally:
        os.write(1, b'\r\npaste-b-finished\r\n')
        termios.tcsetattr(0, termios.TCSANOW, previous)


def exercise(root, command, key, screen_text, status_text, wait_for, environment, spawn, entrypoint, toolbar_paste):
    results = []
    for mode in ['complete', 'timeout']:
        folder = root / ('paste-pressure-' + mode)
        folder.mkdir()
        command("printf '\\npaste-a-shell\\n'")
        wait_for('original paste session A', lambda: 'paste-a-shell' in screen_text())
        key('-M', 'ctrl', '-M', 'shift', '-k', 'e', '-m', 'shift', '-m', 'ctrl')
        command(shlex.join(['/usr/bin/python3', str(Path(__file__).resolve()), 'b', str(folder)]))
        wait_for('independent raw session B', lambda: 'paste-b-ready' in screen_text())
        key('-M', 'ctrl', '-M', 'alt', '-k', 'Left', '-m', 'alt', '-m', 'ctrl')
        wait_for('focused paste session A', lambda: 'paste-a-shell' in screen_text())
        command(shlex.join(['/usr/bin/python3', str(Path(__file__).resolve()), 'a', str(folder), '--mode', mode]))
        wait_for('bracketed paste negotiation', lambda: 'paste-a-ready' in screen_text())
        clipboard = folder / 'clipboard.txt'
        clipboard.write_bytes(PAYLOAD)
        with clipboard.open('rb') as data:
            owner = spawn(['wl-copy', '--foreground', '--type', 'text/plain;charset=utf-8'],
                          'paste-clipboard-' + mode, environment, data)
        wait_for('exact external paste clipboard', lambda: subprocess.check_output(
            ['wl-paste', '--no-newline'], env=environment, timeout=5) == PAYLOAD)
        if entrypoint == 'keyboard':
            key('-M', 'ctrl', '-M', 'shift', '-k', 'v', '-m', 'shift', '-m', 'ctrl')
        else:
            toolbar_paste(folder)
        blocked_file = folder / 'blocked.json'
        wait_for('partly consumed paste and blocked reader', blocked_file.exists)
        blocked = json.loads(blocked_file.read_text())
        assert blocked['kernel_waiting_bytes'] > 0 and blocked['prefix_read'] + blocked['kernel_waiting_bytes'] < len(OPEN + BODY)
        host = None
        if mode == 'timeout':
            def interrupted():
                sources = status_text()
                for name in ['accessible', 'product_log']:
                    lines = [line for line in sources[name].splitlines() if 'bracketed paste interrupted' in line]
                    if lines:
                        return {'source': name, 'message': lines[0]}
                return None
            host = wait_for('explicit interrupted paste report', interrupted)
            save(folder / 'host-status.json', host)
            key('JTC_REJECT_AFTER_TIMEOUT')
        key('-M', 'ctrl', '-M', 'alt', '-k', 'Right', '-m', 'alt', '-m', 'ctrl')
        wait_for('focused independent session B', lambda: 'paste-b-ready' in screen_text())
        key('SESSION-B')
        key('-k', 'Return')
        def complete_b_input():
            path = folder / 'b-progress.json'
            return path.exists() and bytes.fromhex(json.loads(path.read_text())['input_hex']) == b'SESSION-B\r'
        wait_for('input belongs only to session B', complete_b_input)
        progress = json.loads((folder / 'b-progress.json').read_text())
        assert bytes.fromhex(progress['input_hex']) == b'SESSION-B\r', progress
        (folder / 'release-a').touch()
        wait_for('complete pressure paste receipt', (folder / 'a-result.json').exists)
        result = json.loads((folder / 'a-result.json').read_text())
        assert result['status'] == 'passed', result
        (folder / 'finish-b').touch()
        wait_for('final independent input receipt', (folder / 'b-result.json').exists)
        assert bytes.fromhex(json.loads((folder / 'b-result.json').read_text())['input_hex']) == b'SESSION-B\r'
        wait_for('session B remains readable', lambda: 'paste-b-finished' in screen_text())
        result.update(case_id='JTC-IN-005', paste_entrypoint=entrypoint, blocked=blocked, host_failure_report=host,
                      focused_session_ownership='exact session B bytes; paste stayed on A')
        results.append(result)
        if mode == 'complete':
            command('exit')
            wait_for('session A resumes after sibling exit', lambda: 'paste-a-finished' in screen_text())
        if owner.poll() is None:
            owner.terminate()
    save(root / 'paste-pressure-result.json', {'case_id': 'JTC-IN-005', 'status': 'passed',
                                              'profile': 'GTK native shared runtime', 'entrypoint': entrypoint, 'cases': results})
    print('JTC-IN-005 GTK paste pressure passed: one bracket record, ordered replies, focused owner, timeout closure report and rejected late input', flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('role', choices=['a', 'b'])
    parser.add_argument('root', type=Path)
    parser.add_argument('--mode', choices=['complete', 'timeout'], default='complete')
    args = parser.parse_args()
    if args.role == 'a':
        witness_a(args.root, args.mode)
    else:
        witness_b(args.root)
