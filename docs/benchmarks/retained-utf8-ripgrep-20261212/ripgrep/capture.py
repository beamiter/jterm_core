import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import termios

source, output = map(Path, sys.argv[1:])
executable = Path(shutil.which('rg')).resolve()
command = [str(executable), '--no-config', '--heading', '--color', 'always',
           '--sort', 'path', '--line-number', '--max-columns', '100', '--max-columns-preview',
           '-g', '*.rs', 'grapheme|ScrollbackLine', 'src', 'tests']
master, tty = os.openpty()
fcntl.ioctl(tty, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
tty_settings = termios.tcgetattr(tty)
assert tty_settings[1] & termios.OPOST and tty_settings[1] & termios.ONLCR
child = subprocess.Popen(command, cwd=source, stdin=tty, stdout=tty, stderr=tty,
                         env={**os.environ, 'LC_ALL': 'C.UTF-8', 'TERM': 'xterm-256color'})
os.close(tty)
data = bytearray()
try:
    while True:
        try:
            chunk = os.read(master, 65536)
        except OSError as error:
            if error.errno != errno.EIO:
                raise
            break
        if not chunk:
            break
        data.extend(chunk)
finally:
    os.close(master)
assert child.wait() == 0 and b'\r\n' in data and b'\x1b[' in data
payload = output / 'ripgrep-output.bin'
payload.write_bytes(data)
(output / 'capture.json').write_text(json.dumps({
    'command': command, 'grid': [120, 40], 'locale': 'C.UTF-8', 'terminal': 'xterm-256color',
    'executable_sha256': hashlib.sha256(executable.read_bytes()).hexdigest(),
    'version': subprocess.check_output([executable, '--version'], text=True).splitlines()[0],
    'output_sha256': hashlib.sha256(data).hexdigest(), 'bytes': len(data),
    'physical_lines': data.count(b'\r\n'), 'high_bytes': sum(byte >= 128 for byte in data),
}, indent=2)+'\n')
