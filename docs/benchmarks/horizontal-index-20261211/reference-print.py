import os,tty,termios,select,time,json,pathlib,re
saved=termios.tcgetattr(0);tty.setraw(0);records=[]
base=b''.join(f'\x1b[{r+1};1H'.encode()+bytes([65+r])*8 for r in range(5))
cases=[]
for direction in [b'6',b'9']:
 for name,margins,pos in [('interior',b'',(3,4)),('edge',b'',(3,1 if direction==b'6' else 8)),('rectangle',b'\x1b[2;4r\x1b[?69h\x1b[3;6s',(3,3 if direction==b'6' else 6)),('outside-row',b'\x1b[2;4r\x1b[?69h\x1b[3;6s',(1,3 if direction==b'6' else 6)),('outside-col',b'\x1b[2;4r\x1b[?69h\x1b[3;6s',(3,2 if direction==b'6' else 7)),('pending',b'',None)]:
  setup=b'\x1bc'+base+margins+(f'\x1b[{pos[0]};{pos[1]}H'.encode() if pos else b'\x1b[3;8HZ')
  cases.append((direction.decode()+name,setup,b'\x1b'+direction))
def query(q,end):
 os.write(1,q);out=b'';deadline=time.monotonic()+3
 while not out.endswith(end):
  assert select.select([0],[],[],max(0,deadline-time.monotonic()))[0],out
  out+=os.read(0,4096)
 return out
try:
 for name,setup,op in cases:
  os.write(1,setup+op+b'Q')
  cursor=query(b'\x1b[6n',b'R');rows=[];raw=[]
  for r in range(1,6):
   row=''
   for c in range(1,9):
    reply=query(f'\x1b[1;1;{r};{c};{r};{c}*y'.encode(),b'\x1b\\');raw.append(reply.hex());v=int(re.search(rb'!~([0-9A-Fa-f]+)',reply)[1],16);row+=chr(v)
   rows.append(row)
  records.append({'id':name,'setup_hex':setup.hex(),'operation_hex':op.hex(),'cursor_hex':cursor.hex(),'rows':rows,'cell_checksums_hex':raw})
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path('/tmp/jterm-horizontal-index/xterm-print.json').write_text(json.dumps(records,indent=2)+'\n')
