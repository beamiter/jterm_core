import os,sys,tty,termios,time,select,pathlib,json,re
saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def x(name,data):
 os.write(1,data+b'\x1b[c');out=b'';until=time.monotonic()+5
 while not out.endswith(b'c'):assert select.select([0],[],[],max(0,until-time.monotonic()))[0],out;out+=os.read(0,65536)
 rows.append({'name':name,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[v.hex()for v in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
try:
 time.sleep(.5)
 for name,data in [
  ('number-zero',b'\x1b_Ga=T,i=17,I=0,s=1,v=1,C=1;AQID/w==\x1b\\'),
  ('id-zero',b'\x1b_Ga=t,i=0,I=17,s=1,v=1;AQID/w==\x1b\\'),
  ('replace-number',b'\x1b_Ga=t,I=17,s=1,v=1;BAUG/w==\x1b\\'),
  ('replace-old-id',b'\x1b_Ga=t,i=1,s=1,v=1;BwgJ/w==\x1b\\'),
  ('lookup-newest',b'\x1b_Ga=p,I=17,C=1\x1b\\'),
  ('delete-newest',b'\x1b_Ga=d,d=N,I=17\x1b\\'),
  ('lookup-inherited',b'\x1b_Ga=p,I=17,C=1\x1b\\'),
  ('feature-n',b'\x1b_Ga=q,i=71,e=d,d=n\x1b\\'),
  ('feature-N',b'\x1b_Ga=q,i=71,e=d,d=N\x1b\\'),
 ]:x(name,data)

finally:termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
