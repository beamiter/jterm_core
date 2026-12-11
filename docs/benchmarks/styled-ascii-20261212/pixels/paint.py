import os
from pathlib import Path
import select
import sys
import time
import tty

tty.setraw(0)
text = (
    "\x1b[?25l\x1b[2J\x1b[H"
    "\x1b[1;38;2;175;205;235;48;2;11;22;33m"
    "中文终端仓库构建审查状态数据输出批量写入成功"
    "  ASCII words and colored spaces      \x1b[0m"
    "\x1b[2;1H\x1b[4;38;2;215;158;43;48;2;26;45;65m"
    "Styled ASCII spacing and URL example 1234567890       "
    "\x1b[0m\x1b[4;1H\x1b[6n"
)
os.write(1, text.encode())
reply = b""
deadline = time.monotonic() + 5
while not reply.endswith(b"R") and time.monotonic() < deadline:
    if select.select([0], [], [], .1)[0]:
        reply += os.read(0, 32)
assert reply == b"\x1b[4;1R", reply
Path(sys.argv[1]).write_bytes(reply)
time.sleep(12)
