"""Replay the recorded ASCII corpus through native and libvte adapters."""
import argparse
import csv
import hashlib
from pathlib import Path
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--native', type=Path, required=True)
    parser.add_argument('--libvte', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    corpus = b'\x1b[H' + (b'0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ\r\n' * 39) + b'last line\r'
    with tempfile.TemporaryDirectory(prefix='libvte-ascii-') as temporary:
        payload = Path(temporary) / 'ascii.bin'
        payload.write_bytes(corpus)
        expected = 'beb89506ade1d4d4a77a6e0194a5616a3bb7595460b1084364a4b5f82216f290'
        if hashlib.sha256(payload.read_bytes()).hexdigest() != expected:
            raise ValueError('recorded corpus changed')
        with args.output.open('x', newline='') as output:
            writer = csv.writer(output, lineterminator='\n')
            writer.writerow(['sample', 'engine', 'nanoseconds', 'cursor_row',
                             'cursor_col', 'pending_wrap', 'checksum', 'cpu_nanoseconds'])
            for sample in range(7):
                order = ['native', 'libvte'] if sample % 2 == 0 else ['libvte', 'native']
                for engine in order:
                    command = [str(getattr(args, engine).resolve()), str(payload), '10000']
                    if engine == 'native':
                        command.append('0')
                    fields = subprocess.check_output(command, text=True, timeout=35).strip().split(',')
                    if fields[1:5] != ['39', '0', '0', 'b1254979b07d5958']:
                        raise ValueError(f'{engine} final state mismatch {fields}')
                    if engine == 'native':
                        fields = fields[:5] + ['']
                    writer.writerow([sample, engine, *fields])
                    output.flush()


if __name__ == '__main__':
    main()
