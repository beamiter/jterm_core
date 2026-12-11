import os,sys,tty,termios,select,time,json,pathlib,re
saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def x(name,data):
 os.write(1,data+b'\x1b[c');out=b'';end=time.monotonic()+5
 while not out.endswith(b'c'):assert select.select([0],[],[],max(0,end-time.monotonic()))[0],out;out+=os.read(0,4096)
 rows.append({'name':name,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[v.hex()for v in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
try:
 time.sleep(.5)
 for n,selector in enumerate(['i','I','A'],1):
  id=2000+n;x(f'display-{selector}',f'\x1b_Ga=T,i={id},s=1,v=1,C=1;AQID/w==\x1b\\'.encode());x(f'delete-{selector}',f'\x1b_Ga=d,d={selector},i={id}\x1b\\'.encode())
finally:termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
