import pathlib,json,zlib,struct
from kittens.tui.images import GraphicsCommand
p=pathlib.Path('/tmp/jterm-image-number')
def png(color):
 def chunk(t,b):return struct.pack('>I',len(b))+t+b+struct.pack('>I',zlib.crc32(t+b)&0xffffffff)
 return b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',64,64,8,6,0,0,0))+chunk(b'IDAT',zlib.compress((b'\0'+bytes(color)*64)*64))+chunk(b'IEND',b'')
out={}
for name,fmt,data,level in [('red',24,bytes([255,0,0])*4096,-1),('blue',32,bytes([0,0,255,255])*4096,-1),('green',100,png([0,255,0,255]),0)]:
 gc=GraphicsCommand();gc.a='t';gc.I=17;gc.f=fmt
 if fmt!=100:gc.s=64;gc.v=64
 out[name]=[x.hex()for x in gc.iter_transmission_chunks(data,level=level)]
(p/'client-packets.json').write_text(json.dumps(out,indent=2)+'\n')
