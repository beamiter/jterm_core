import os,sys,tty,termios,time,select,json,pathlib
p=pathlib.Path('/tmp/jterm-kitty-features');saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
try:
 time.sleep(.5)
 for case in json.loads((p/'cases.json').read_text()):
  packet=b'\x1b_G'+case['controls'].encode()+b';'+case.get('data','').encode()+b'\x1b\\';os.write(1,packet);reply=b'';end=time.monotonic()+5
  while not reply.endswith(b'\x1b\\'):
   assert select.select([0],[],[],max(0,end-time.monotonic()))[0],reply
   reply+=os.read(0,4096)
  rows.append(dict(case,input_hex=packet.hex(),reply_hex=reply.hex()))
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
