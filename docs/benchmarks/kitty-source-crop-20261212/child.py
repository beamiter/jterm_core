import os,sys,tty,termios,time,select,pathlib,json,re
saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def x(name,data):
 os.write(1,data+b'\x1b[c');out=b'';until=time.monotonic()+5
 while not out.endswith(b'c'):assert select.select([0],[],[],max(0,until-time.monotonic()))[0],out;out+=os.read(0,65536)
 rows.append({'name':name,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[v.hex()for v in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
try:
 time.sleep(.5)
 import base64
 pixels=bytes([255,0,0,255,0,255,0,255,0,0,255,255,255,255,0,255])
 x('upload',b'\x1b_Ga=t,i=77,s=2,v=2;'+base64.b64encode(pixels)+b'\x1b\\')
 for n,c in [('whole',''),('right','x=1'),('bottom','y=1'),('one','x=1,y=1,w=1,h=1'),('width','w=1'),('overflow','x=1,w=9'),('outside','x=2'),('outside-y','y=2'),('zero','w=0,h=0')]:
  x(n,f'\x1b_Ga=p,i=77,c=2,r=2,C=1{","+c if c else ""}\x1b\\'.encode())

finally:termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
