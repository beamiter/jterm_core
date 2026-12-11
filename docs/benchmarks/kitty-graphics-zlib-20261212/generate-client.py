from kittens.tui.images import GraphicsCommand
from pathlib import Path
g=GraphicsCommand();g.a="q";g.i=45;g.s=32;g.v=32
Path("/tmp/jterm-kitty-compression/client.bin").write_bytes(b"".join(g.iter_transmission_chunks(bytes((10,20,30,255))*1024)))
