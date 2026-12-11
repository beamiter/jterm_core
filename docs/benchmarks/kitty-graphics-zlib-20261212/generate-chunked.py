from kittens.tui.images import GraphicsCommand
from pathlib import Path
import random
r=random.Random(42)
block=b''.join(bytes((r.randrange(256),r.randrange(256),r.randrange(256),255)) for _ in range(2048))
raw=block*8
g=GraphicsCommand();g.a='t';g.i=60;g.s=128;g.v=128
p=Path('/tmp/jterm-kitty-compression')
p.joinpath('chunked-raw.bin').write_bytes(raw)
p.joinpath('chunked-client.bin').write_bytes(b''.join(g.iter_transmission_chunks(raw)))
