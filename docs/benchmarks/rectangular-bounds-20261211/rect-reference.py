import os,tty,termios,select,time,json,pathlib,re
saved=termios.tcgetattr(0);tty.setraw(0);records=[]
base=b''.join(f'\x1b[{r+1};1H'.encode()+bytes([65+r])*8 for r in range(5))
cases=[]
base=b''.join(f'\x1b[{r+1};1H'.encode()+bytes(range(65+8*r,73+8*r)) for r in range(5))
for origin in [False,True]:
 margins=b'\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[?6h' if origin else b''
 height,width=(3,4) if origin else (5,8)
 for name,op in [('fill-top',f'88;{height+1};1;99;99$x'),('fill-left',f'88;1;{width+1};99;99$x'),('erase-top',f'{height+1};1;99;99$z'),('erase-left',f'1;{width+1};99;99$z'),('selective-top',f'{height+1};1;99;99${{'),('selective-left',f'1;{width+1};99;99${{'),('copy-source-top',f'{height+1};1;99;99;1;1;1;1$v'),('copy-source-left',f'1;{width+1};99;99;1;1;1;1$v'),('copy-target-top',f'1;1;1;2;1;{height+1};1;1$v'),('copy-target-left',f'1;1;1;2;1;1;{width+1};1$v'),('fill-clip','88;2;2;99;99$x'),('copy-clip',f'1;1;2;2;1;{height};{width};1$v')]:
  cases.append((('origin-' if origin else 'page-')+name,b'\x1bc'+base+margins+b'\x1b[1;1H',b'\x1b['+op.encode()))
def query(q,end):
 os.write(1,q);out=b'';deadline=time.monotonic()+3
 while not out.endswith(end):
  assert select.select([0],[],[],max(0,deadline-time.monotonic()))[0],out
  out+=os.read(0,4096)
 return out
try:
 for name,setup,op in cases:
  os.write(1,setup+op)
  cursor=query(b'\x1b[6n',b'R');os.write(1,b'\x1b[?6l');rows=[];raw=[]
  for r in range(1,6):
   row=''
   for c in range(1,9):
    reply=query(f'\x1b[1;1;{r};{c};{r};{c}*y'.encode(),b'\x1b\\');raw.append(reply.hex());v=int(re.search(rb'!~([0-9A-Fa-f]+)',reply)[1],16);row+=chr(v)
   rows.append(row)
  records.append({'id':name,'setup_hex':setup.hex(),'operation_hex':op.hex(),'cursor_hex':cursor.hex(),'rows':rows,'cell_checksums_hex':raw})
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path('/tmp/jterm-horizontal-index/rect.json').write_text(json.dumps(records,indent=2)+'\n')
