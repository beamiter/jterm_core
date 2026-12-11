import os,sys,tty,termios,time,select,json,pathlib,zlib,base64
p=pathlib.Path('/tmp/jterm-kitty-compression');saved=termios.tcgetattr(0);tty.setraw(0);records=[]
try:
 time.sleep(.5)
 for n,color in enumerate([(10,20,30),(40,50,60)]):
  raw=bytes((*color,255))*4;data=raw if n==0 else zlib.compress(raw)
  header='a=T,i=77,f=32,s=2,v=2,C=1'+(',o=z' if n else '')
  packet=b'\x1b[?25l\x1b[H\x1b_G'+header.encode()+b';'+base64.b64encode(data)+b'\x1b\\';os.write(1,packet);reply=b'';end=time.monotonic()+5
  while not reply.endswith(b'\x1b\\'):
   assert select.select([0],[],[],max(0,end-time.monotonic()))[0],reply
   reply+=os.read(0,4096)
  assert reply==b'\x1b_Gi=77;OK\x1b\\',reply
  records.append({'case':n,'compressed':bool(n),'color':color,'input_hex':packet.hex(),'reply_hex':reply.hex()})
  (p/'render-final-state.json').write_text(json.dumps({'case':n,'color':color}))
  while not (p/f'captured-final-{n}').exists():assert time.monotonic()<end;time.sleep(.03)
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(records,indent=2)+'\n')
