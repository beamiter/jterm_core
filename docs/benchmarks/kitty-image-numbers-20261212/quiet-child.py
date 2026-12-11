import os,sys,tty,termios,time,select,pathlib,json,re
saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def x(name,data):
 os.write(1,data+b'\x1b[c');out=b'';until=time.monotonic()+5
 while not out.endswith(b'c'):assert select.select([0],[],[],max(0,until-time.monotonic()))[0],out;out+=os.read(0,65536)
 rows.append({'name':name,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[v.hex()for v in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
try:
 time.sleep(.5)
 for quiet in [0,1,2]:
  x('upload-q'+str(quiet),f'\x1b_Ga=T,I=17,s=1,v=1,C=1,q={quiet};AQID/w==\x1b\\'.encode())
  x('put-q'+str(quiet),f'\x1b_Ga=p,I=17,C=1,q={quiet}\x1b\\'.encode())
  x('missing-q'+str(quiet),f'\x1b_Ga=p,I=99,C=1,q={quiet}\x1b\\'.encode())
  x('both-q'+str(quiet),f'\x1b_Ga=p,i=1,I=17,q={quiet}\x1b\\'.encode())
  x('soft-q'+str(quiet),f'\x1b_Ga=d,d=n,I=17,q={quiet}\x1b\\'.encode())
  x('reput-q'+str(quiet),f'\x1b_Ga=p,I=17,C=1,q={quiet}\x1b\\'.encode())
  x('hard-q'+str(quiet),f'\x1b_Ga=d,d=N,I=17,q={quiet}\x1b\\'.encode())
  x('after-hard-q'+str(quiet),b'\x1b_Ga=p,I=17,C=1\x1b\\')

finally:termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
