import os,sys,tty,termios,select,time,json,pathlib
p=pathlib.Path('/tmp/jterm-kitty-features/quiet');saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
try:
 time.sleep(.5)
 for c in json.loads((p/'cases.json').read_text()):
  data=b'\x1b_G'+c['control'].encode()+b'\x1b\\\x1b[c';os.write(1,data);out=b'';end=time.monotonic()+5
  while not out.endswith(b'c'):
   assert select.select([0],[],[],max(0,end-time.monotonic()))[0],out
   out+=os.read(0,4096)
  rows.append(dict(c,input_hex=data.hex(),reply_hex=out.hex()))
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
