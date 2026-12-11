#!/usr/bin/env python3
"""Correlate PTY writes with presented commits after observed title markers.

Without a SHM audit, the metric identifies protocol event order. Optional SHM
auditing verifies phase-color pixels in the exact attached presented buffer.
Neither mode measures physical display presentation.
"""
import argparse
import json
import os
from pathlib import Path
import re
import runpy
import select
import termios
import time
import tty

PRESENTATION = runpy.run_path(str(Path(__file__).with_name('wayland-presentation-evidence.py')))
EXTRACT = PRESENTATION['extract']
REQUEST = re.compile(PRESENTATION['REQUEST'].pattern.removeprefix('-> '))
CLOCK = PRESENTATION['CLOCK']
PRESENTED = PRESENTATION['PRESENTED']
BIND = re.compile(r'\bwl_registry[@#]\d+\.bind\(\d+, "wp_presentation", \d+, new id [^)]*[@#](\d+)\)')
SHM = runpy.run_path(str(Path(__file__).with_name('wayland_shm_pixels.py')))
TITLE = re.compile(r'-> xdg_toplevel[@#](\d+)\.set_title\("jterm-phase-(\d+)"\)')


def phase_color(phase, unique):
    if unique:
        # The green block offset keeps colors distinct when red repeats.
        return (17 + phase % 200, 37 + (phase * 13 + phase // 200) % 200,
                53 + (phase * 19) % 200)
    return (17, 223, 87) if phase % 2 else (229, 39, 137)


def producer(directory, phases, unique_colors=False):
    clock = {'pid': os.getpid(),
             'time_namespace': os.readlink('/proc/self/ns/time'),
             'timens_offsets': Path('/proc/self/timens_offsets').read_text(),
             'boot_id': Path('/proc/sys/kernel/random/boot_id').read_text().strip()}
    with (directory / 'producer-clock.json').open('x') as output:
        json.dump(clock, output, indent=2)
    settings = termios.tcgetattr(0)
    try:
        tty.setraw(0)
        with (directory / 'writes.jsonl').open('x') as events:
            for phase in range(1, phases + 1):
                color = phase_color(phase, unique_colors)
                payload = ('\x1b[?25l\x1b[H\x1b[48;2;%d;%d;%dm' % color
                           + (' ' * 40 + '\r\n') * 10 + '\x1b[0m'
                           + f'\x1b]0;jterm-phase-{phase:04}\x07\x1b[6n').encode()
                start = time.clock_gettime_ns(time.CLOCK_MONOTONIC)
                offset = 0
                while offset < len(payload):
                    written = os.write(1, payload[offset:])
                    if written <= 0:
                        raise RuntimeError('PTY write made no progress')
                    offset += written
                flushed = time.clock_gettime_ns(time.CLOCK_MONOTONIC)
                reply = bytearray()
                deadline = time.monotonic() + 5
                while not re.search(rb'\x1b\[\d+;\d+R', reply):
                    remaining = deadline - time.monotonic()
                    if remaining <= 0 or not select.select([0], [], [], remaining)[0]:
                        raise TimeoutError('cursor position barrier did not reply')
                    data = os.read(0, 4096)
                    if not data:
                        raise RuntimeError('terminal closed before cursor reply')
                    reply.extend(data)
                events.write(json.dumps({'phase': phase, 'color_rgb': list(color), 'write_start_ns': start,
                                         'write_finished_ns': flushed,
                                         'dsr_received_ns': time.clock_gettime_ns(time.CLOCK_MONOTONIC),
                                         'dsr_reply_hex': reply.hex()}) + '\n')
                events.flush()
                deadline = time.monotonic() + 10
                while not (directory / f'ack-{phase}').exists():
                    if time.monotonic() >= deadline:
                        raise TimeoutError('presentation observer did not acknowledge phase')
                    time.sleep(.005)
    finally:
        try:
            os.write(1, b'\x1b[0m\x1b[?25h')
        finally:
            termios.tcsetattr(0, termios.TCSANOW, settings)


def compositor_clock(client, server):
    """Recover a missing client clock only for a corroborated connection."""
    client_binds = [int(match[1]) for line in client if (match := BIND.search(line))]
    server_binds = [int(match[1]) for line in server if (match := BIND.search(line))]
    if len(client_binds) != 1 or client_binds != server_binds:
        raise ValueError('expected one matching presentation binding on the isolated compositor')
    manager, = client_binds
    client_requests = [match.groups() for line in client if (match := REQUEST.search(line))]
    server_requests = [match.groups() for line in server if (match := REQUEST.search(line))]
    if (not client_requests or client_requests != server_requests
            or any(int(request[0]) != manager for request in client_requests)):
        raise ValueError('presentation requests do not match between client and compositor')

    def outcomes(lines):
        return [(int(match[1]), tuple(int(value) for value in match[2].split(',')))
                for line in lines if (match := PRESENTED.search(line))]

    client_outcomes = outcomes(client)
    # The compositor can send a final event before shutdown without the
    # client reading it. Every observed client presentation must match.
    if not client_outcomes or outcomes(server)[:len(client_outcomes)] != client_outcomes:
        raise ValueError('presented events do not match between client and compositor')
    clocks = [(int(match[1]), int(match[2])) for line in server if (match := CLOCK.search(line))]
    if len(clocks) != 1 or clocks[0][0] != manager:
        raise ValueError('missing or ambiguous compositor presentation clock')
    return clocks[0]


def correlate(lines, writes, compositor_lines=None, *, shm_directory=None, minimum_pixels=10000):
    markers = []
    surfaces = {}
    toplevels = {}
    shell_surface = re.compile(r'-> xdg_wm_base[@#]\d+\.get_xdg_surface\(new id xdg_surface[@#](\d+), wl_surface[@#](\d+)\)')
    toplevel = re.compile(r'-> xdg_surface[@#](\d+)\.get_toplevel\(new id xdg_toplevel[@#](\d+)\)')
    for number, line in enumerate(lines, 1):
        if match := shell_surface.search(line):
            surfaces[int(match[1])] = int(match[2])
        if match := toplevel.search(line):
            toplevels[int(match[2])] = surfaces[int(match[1])]
        match = TITLE.search(line)
        if match:
            markers.append((int(match[2]), number, toplevels[int(match[1])]))
    receipts = EXTRACT(lines)
    frame_audit = SHM['frames'](lines) if shm_directory is not None else {}
    if compositor_lines is not None:
        manager, clock_id = compositor_clock(lines, compositor_lines)
        for receipt in receipts:
            if receipt['presentation_manager'] != manager:
                continue
            if receipt['clock_id'] is None:
                receipt.update(clock_id=clock_id, clock_source='corroborated compositor trace')
            elif receipt['clock_id'] != clock_id:
                raise ValueError('client and compositor presentation clocks differ')
    results = []
    for write in writes:
        phase = write['phase']
        matching = [(number, surface) for identity, number, surface in markers if identity == phase]
        result = {**write, 'status': 'pending'}
        if len(matching) > 1:
            raise ValueError(f'duplicate title marker for phase {phase}')
        if matching:
            title_line, surface = matching[0]
            following = min((number for _, number, _ in markers if number > title_line), default=len(lines) + 1)
            candidates = [row for row in receipts if row['surface_id'] == surface and row['request_line'] > title_line
                          and row.get('outcome_line', following) < following
                          and row['status'] == 'presented']
            for receipt in sorted(candidates, key=lambda row: row['commit_line']):
                if shm_directory is not None:
                    frame = frame_audit.get((receipt['surface_id'], receipt['commit']))
                    if frame is None or frame['commit_line'] != receipt['commit_line']:
                        raise ValueError('presented commit lacks an exact SHM snapshot')
                    pixels = SHM['color_evidence'](shm_directory, frame, write['color_rgb'])
                    result.setdefault('candidate_pixels', []).append({
                        'commit': receipt['commit'], **pixels})
                    if pixels['matching_opaque_pixels'] < minimum_pixels:
                        continue
                    result['pixels'] = pixels
                if receipt['clock_id'] != time.CLOCK_MONOTONIC:
                    raise ValueError('presentation clock does not match producer CLOCK_MONOTONIC')
                elapsed = receipt['timestamp_ns'] - write['write_finished_ns']
                if elapsed < 0:
                    raise ValueError('presentation predates the write on the declared clock')
                result.update(status='observed', title_line=title_line, receipt=receipt,
                              write_to_selected_present_ns=elapsed)
                break
        results.append(result)
    return results


def verify_clock_proof(proof):
    processes = proof['processes']
    if len(processes) < 2:
        raise ValueError('producer and compositor clock observations required')
    boots = {record['boot_id'] for record in processes.values()}
    offsets = set()
    for record in processes.values():
        rows = [line.split() for line in record['timens_offsets'].splitlines()]
        monotonic = [row for row in rows if row[0] == 'monotonic']
        if len(monotonic) != 1 or len(monotonic[0]) != 3:
            raise ValueError('missing MONOTONIC namespace offset')
        offsets.add(tuple(int(value) for value in monotonic[0][1:]))
    if len(boots) != 1 or len(offsets) != 1:
        raise ValueError('producer and compositor clock domains differ')
    return {'boot_id': boots.pop(), 'monotonic_offset': list(offsets.pop())}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest='mode', required=True)
    produce = modes.add_parser('producer')
    produce.add_argument('directory', type=Path)
    produce.add_argument('--phases', type=int, default=12)
    produce.add_argument('--unique-colors', action='store_true')
    analyze = modes.add_parser('analyze')
    analyze.add_argument('--trace', type=Path, required=True)
    analyze.add_argument('--writes', type=Path, required=True)
    analyze.add_argument('--clock-proof', type=Path, required=True)
    analyze.add_argument('--shm-directory', type=Path)
    analyze.add_argument('--minimum-pixels', type=int, default=10000)
    analyze.add_argument('--compositor-trace', type=Path,
                         help='isolated server trace corroborating a missing client clock event')
    args = parser.parse_args()
    if args.mode == 'analyze' and args.minimum_pixels < 1:
        parser.error('minimum-pixels must be positive')
    if args.mode == 'producer':
        if not 1 <= args.phases <= 1000:
            parser.error('phases must be 1..1000')
        producer(args.directory, args.phases, args.unique_colors)
    else:
        proof = json.loads(args.clock_proof.read_text())
        producer_clock = json.loads(args.writes.with_name('producer-clock.json').read_text())
        producer_pid = str(producer_clock.pop('pid'))
        if proof['processes'].get(producer_pid) != producer_clock:
            raise ValueError('clock proof does not include the actual producer receipt')
        clock = verify_clock_proof(proof)
        compositor_lines = (args.compositor_trace.read_text().splitlines()
                            if args.compositor_trace else None)
        rows = correlate(args.trace.read_text().splitlines(),
                         [json.loads(line) for line in args.writes.read_text().splitlines()],
                         compositor_lines, shm_directory=args.shm_directory,
                         minimum_pixels=args.minimum_pixels)
        print(json.dumps({'schema': 'wayland-write-marker-presentation/v1',
                          'scope': ('write to presented commit with verified attached SHM phase-color pixels'
                                    if args.shm_directory else
                                    'write to selected presented commit following parsed title marker; pixel inclusion unverified'),
                          'clock_proof': clock,
                          'status': 'observed' if rows and all(row['status'] == 'observed' for row in rows) else 'incomplete',
                          'phases': rows}, indent=2))
        return int(not rows or any(row['status'] != 'observed' for row in rows))


if __name__ == '__main__':
    raise SystemExit(main())
