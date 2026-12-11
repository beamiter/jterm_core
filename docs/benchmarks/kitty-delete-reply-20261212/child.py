import os,sys,tty,termios,time,select,pathlib,json,re
saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def x(name,data):
 os.write(1,data+b'\x1b[c');out=b'';until=time.monotonic()+5
 while not out.endswith(b'c'):assert select.select([0],[],[],max(0,until-time.monotonic()))[0],out;out+=os.read(0,65536)
 rows.append({'name':name,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[v.hex()for v in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
try:
 time.sleep(.5)
 for selector in ['i','I','a','A','']:
  for q in [0,1,2]:
   for known in [True,False]:
    ident=100+len(rows);prefix=f'a=d,i={ident},q={q}'+(f',d={selector}'if selector else '')
    if known:x(f'seed-{selector}-{q}',f'\x1b_Ga=T,i={ident},s=1,v=1,C=1;AQID/w==\x1b\\'.encode())
    x(f'delete-{selector or "default"}-q{q}-{"known"if known else"unknown"}',b'\x1b_G'+prefix.encode()+b'\x1b\\')
 for name,control,payload in [('selector','a=d,d=Z,i=9000',b''),('data','a=d,d=i,i=9001',b'AA=='),('more','a=d,d=i,i=9002,m=1',b''),('transport','a=d,d=i,i=9003,t=f',b'')]:
  x('invalid-'+name,b'\x1b_G'+control.encode()+b';'+payload+b'\x1b\\')
 x('pending-prefix',b'\x1b_Ga=T,i=9500,s=1,v=1,C=1,m=1;AQID\x1b\\')
 x('pending-delete',b'\x1b_Ga=d,d=A,i=9501\x1b\\')
 x('pending-final',b'\x1b_G;BA==\x1b\\')
 x('pending-put',b'\x1b_Ga=p,i=9500\x1b\\')
finally:termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
