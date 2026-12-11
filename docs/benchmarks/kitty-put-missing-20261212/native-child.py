import os,sys,tty,termios,time,select,pathlib,json,re
saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def exchange(name,packet):
 os.write(1,packet+b'\x1b[c');out=b'';end=time.monotonic()+5
 while not out.endswith(b'c'):
  assert select.select([0],[],[],max(0,end-time.monotonic()))[0],out;out+=os.read(0,4096)
 rows.append({'name':name,'input_hex':packet.hex(),'reply_hex':out.hex(),'graphics_hex':[x.hex()for x in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
try:
 time.sleep(.5)
 for q in [0,1,2]:exchange(f'missing-q{q}',f'\x1b_Ga=p,i={1001+q},q={q}\x1b\\'.encode())
 exchange('max-id',b'\x1b_Ga=p,i=4294967295\x1b\\')
 exchange('display',b'\x1b_Ga=T,i=1004,s=1,v=1,C=1;AQID/w==\x1b\\')
 exchange('clear-then-put',b'\x1b_Ga=d,d=A\x1b\\\x1b_Ga=p,i=1004\x1b\\')
 exchange('display-soft',b'\x1b_Ga=T,i=1005,s=1,v=1,C=1;AQID/w==\x1b\\')
 exchange('soft-then-put',b'\x1b_Ga=d\x1b\\\x1b_Ga=p,i=1005\x1b\\')
 exchange('existing-q1',b'\x1b_Ga=p,i=1005,q=1\x1b\\')
 exchange('unknown-delete',b'\x1b_Ga=d,d=I,i=12345\x1b\\')
finally:termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
