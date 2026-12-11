"""Record query replies from an actual terminal PTY."""
import argparse
import json
import os
from pathlib import Path
import select
import termios
import time
import tty

QUERIES = {
    'primary_da': b'\x1b[c',
    'secondary_da': b'\x1b[>c',
    'tertiary_da': b'\x1b[=c',
    'version': b'\x1b[>q',
    'cursor': b'\x1b[6n',
    'decrqm2026': b'\x1b[?2026$p',
    'decrqm2027': b'\x1b[?2027$p',
    'decrqm1006': b'\x1b[?1006$p',
    'decrqm1049': b'\x1b[?1049$p',
    'kitty_keyboard': b'\x1b[?u',
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    original = termios.tcgetattr(0)
    observations = {}
    try:
        tty.setraw(0)
        for name, query in QUERIES.items():
            os.write(1, query)
            deadline = time.monotonic() + 0.5
            reply = bytearray()
            while time.monotonic() < deadline:
                if select.select([0], [], [], max(0, deadline - time.monotonic()))[0]:
                    chunk = os.read(0, 4096)
                    if not chunk:
                        raise RuntimeError('terminal closed before query observation ended')
                    reply.extend(chunk)
            observations[name] = {'query_hex': query.hex(), 'reply_hex': reply.hex()}
        with args.output.open('x') as output:
            json.dump(observations, output, indent=2)
            output.write('\n')
    finally:
        termios.tcsetattr(0, termios.TCSANOW, original)


if __name__ == '__main__':
    main()
