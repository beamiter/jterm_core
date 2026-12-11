import os,sys,tty,termios,time,select,pathlib,json,re
saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def x(name,data):
 os.write(1,data+b'\x1b[c');out=b'';until=time.monotonic()+5
 while not out.endswith(b'c'):assert select.select([0],[],[],max(0,until-time.monotonic()))[0],out;out+=os.read(0,65536)
 rows.append({'name':name,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[v.hex()for v in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
try:
 time.sleep(.5)
 for name,data in [
 ('missing',b'\x1b_Ga=p,i=7,p=17,C=1\x1b\\'),
 ('upload',b'\x1b_Ga=t,i=7,p=17,s=1,v=1;AQID/w==\x1b\\'),
 ('place17',b'\x1b[1;1H\x1b_Ga=p,i=7,p=17,c=1,r=1,C=1\x1b\\'),
 ('place18',b'\x1b[1;5H\x1b_Ga=p,i=7,p=18,c=1,r=1,C=1\x1b\\'),
 ('delete17',b'\x1b_Ga=d,d=I,i=7,p=17\x1b\\'),
 ('resource-alive',b'\x1b[2;1H\x1b_Ga=p,i=7,p=19,c=1,r=1,C=1\x1b\\'),
 ('delete18',b'\x1b_Ga=d,d=I,i=7,p=18\x1b\\'),
 ('delete19',b'\x1b_Ga=d,d=I,i=7,p=19\x1b\\'),
 ('resource-gone',b'\x1b_Ga=p,i=7,p=20,C=1\x1b\\'),
 ]:x(name,data)

finally:termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
