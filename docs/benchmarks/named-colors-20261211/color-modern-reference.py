import os,tty,termios,select,time,json,pathlib,re
saved=termios.tcgetattr(0);tty.setraw(0);records=[]
names=[]
for line in pathlib.Path('/tmp/jterm-margin-status/rgb-1.1.0/rgb.txt').read_text().splitlines():
 m=re.match(r'\s*\d+\s+\d+\s+\d+\s+(.+?)\s*$',line)
 if m:names.append(m[1])
names+=[' red','red ','r e d','RED','light\tgoldenrod yellow','light  goldenrod yellow','red\u00a0','gray101','transparent','rebeccapurple']
try:
 for name in names:
  data=b'\x1b]11;#112233\x07'+b'\x1b]11;'+name.encode()+b'\x07\x1b]11;?\x07';os.write(1,data);out=b'';deadline=time.monotonic()+3
  while not out.endswith(b'\x07'):
   assert select.select([0],[],[],max(0,deadline-time.monotonic()))[0],(name,out)
   out+=os.read(0,4096)
  records.append({'name':name,'input_hex':data.hex(),'response_hex':out.hex()})
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path('/tmp/jterm-control-probe/color-xterm411.json').write_text(json.dumps(records,indent=2)+'\n')
