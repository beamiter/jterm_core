import os,sys,tty,termios,select,time,json,pathlib
p=pathlib.Path('/tmp/jterm-kitty-compression');out=pathlib.Path(sys.argv[1]);saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
try:
 time.sleep(.5)
 for case in json.loads((p/'cases-chunked.json').read_text()):
  os.write(1,bytes.fromhex(case['input_hex']));reply=b'';end=time.monotonic()+5
  while not reply.endswith(b'\x1b\\'):
   assert select.select([0],[],[],max(0,end-time.monotonic()))[0],reply
   reply+=os.read(0,4096)
  rows.append(dict(case,reply_hex=reply.hex()))
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);out.write_text(json.dumps(rows,indent=2)+'\n')
