import os,sys,tty,termios,select,time,pathlib,json,re
p=pathlib.Path('/tmp/jterm-kitty-features/interleave');saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
try:
 time.sleep(.5)
 for q in [0,1,2]:
  packet=b'\x1b_Ga=T,i=94,s=1,v=1,C=1,m=1;AQID\x1b\\'+f'\x1b_Ga=q,i=95,e=T,U=1,C=1,q={q};not-base64\x1b\\'.encode()+b'\x1b_G;BA==\x1b\\\x1b[c'
  os.write(1,packet);reply=b'';end=time.monotonic()+5
  while not reply.endswith(b'c'):
   assert select.select([0],[],[],max(0,end-time.monotonic()))[0],reply
   reply+=os.read(0,4096)
  rows.append({'q':q,'input_hex':packet.hex(),'reply_hex':reply.hex(),'graphics_replies_hex':[x.hex() for x in re.findall(rb'\x1b_G.*?\x1b\\',reply)]})
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
