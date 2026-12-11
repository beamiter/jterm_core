import os,sys,tty,termios,time,select,json,pathlib
p=pathlib.Path('/tmp/jterm-icat-clear/partial-hosted');saved=termios.tcgetattr(0);tty.setraw(0)
def read(end):
 out=b'';until=time.monotonic()+8
 while not out.endswith(end):assert select.select([0],[],[],max(0,until-time.monotonic()))[0],out;out+=os.read(0,4096)
 return out
def barrier(data):os.write(1,data+b'\x1b[5n');assert read(b'n')==b'\x1b[0n'
def stage(n):
 (p/'state.json').write_text(json.dumps({'case':n}));until=time.monotonic()+8
 while not (p/f'done-{n}').exists():assert time.monotonic()<until;time.sleep(.03)
try:
 time.sleep(.5)
 os.write(1,b'\x1b[?25lhistory-text\x1b[H\x1b_Ga=T,i=302,s=1,v=1,c=1,r=4,C=1;ChQe/w==\x1b\\');assert read(b'\x1b\\')==b'\x1b_Gi=302;OK\x1b\\'
 rows=os.get_terminal_size(0).lines;barrier(f'\x1b[{rows};1H'.encode()+b'\r\n'*2);stage(0)
 barrier(b'\x1b_Ga=d,d=A\x1b\\');stage(1);stage(2)
finally:
 extra=os.read(0,4096) if select.select([0],[],[],.1)[0] else b''
 (p/'key-report.json').write_text(json.dumps({'unhandled_key_bytes_hex':extra.hex()}))
 termios.tcsetattr(0,termios.TCSANOW,saved)
