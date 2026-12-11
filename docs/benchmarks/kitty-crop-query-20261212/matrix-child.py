import os,sys,tty,termios,time,select,pathlib,json,re
saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def x(name,data):
 os.write(1,data+b'\x1b[c');out=b'';until=time.monotonic()+5
 while not out.endswith(b'c'):assert select.select([0],[],[],max(0,until-time.monotonic()))[0],out;out+=os.read(0,65536)
 rows.append({'name':name,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[v.hex()for v in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
try:
 time.sleep(.5)
 for action in ['T','p','t','q']:
  for name,fields in [('crop','x=1,y=1,w=1,h=1'),('zero','x=0,y=0,w=0,h=0'),('outside','x=2,y=2,w=1,h=1'),('max','x=4294967295,w=4294967295'),('size','s=2,v=2,x=1,y=1,w=99,h=99')]:
   x(action+'-'+name,f'\x1b_Ga=q,e={action},i=71,{fields}\x1b\\'.encode())
 for quiet in [0,1,2]:
  for fields in ['s=2,v=2,x=1,y=1,w=99,h=99','f=24,s=2,v=2,w=4294967295','s=64,v=64,x=32,y=32,w=32,h=32']:
   x('bounded-q'+str(quiet)+'-'+fields,f'\x1b_Ga=q,e=T,i=71,q={quiet},{fields}\x1b\\'.encode())

finally:termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
