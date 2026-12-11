import os,sys,tty,termios,time,select,pathlib,json,re
saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def x(name,data):
 os.write(1,data+b'\x1b[6n\x1b[c');out=b'';until=time.monotonic()+5
 while not out.endswith(b'c'):assert select.select([0],[],[],max(0,until-time.monotonic()))[0],out;out+=os.read(0,65536)
 rows.append({'name':name,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[v.hex()for v in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
try:
 time.sleep(.5)
 for geometry in ['',',c=2,r=2',',c=2',',r=2']:
  for delete in ['a','A','i','I']:
   x('seed',b'\x1b[3;5H\x1b_Ga=T,i=77,s=2,v=2,c=2,r=2,C=1;AQIDBAUGBwgJCgsMDQ4PEA==\x1b\\')
   x('empty'+geometry,f'\x1b_Ga=p,i=77,x=2,C=1{geometry}\x1b\\'.encode())
   x('delete-'+delete+geometry,f'\x1b_Ga=d,i=77,d={delete}\x1b\\'.encode())
   x('put-after-'+delete+geometry,b'\x1b_Ga=p,i=77,C=1\x1b\\')

finally:termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
