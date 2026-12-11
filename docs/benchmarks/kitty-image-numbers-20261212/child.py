import os,sys,tty,termios,time,select,pathlib,json,re
saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def x(name,data):
 os.write(1,data+b'\x1b[c');out=b'';until=time.monotonic()+5
 while not out.endswith(b'c'):assert select.select([0],[],[],max(0,until-time.monotonic()))[0],out;out+=os.read(0,65536)
 rows.append({'name':name,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[v.hex()for v in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
try:
 time.sleep(.5)
 for name,data in [
  ('put-missing',b'\x1b_Ga=p,I=17,C=1\x1b\\'),
  ('upload',b'\x1b_Ga=t,I=17,s=1,v=1;AQID/w==\x1b\\'),
  ('put',b'\x1b_Ga=p,I=17,C=1\x1b\\'),
  ('upload-new',b'\x1b_Ga=t,I=17,s=1,v=1;BAUG/w==\x1b\\'),
  ('put-new',b'\x1b_Ga=p,I=17,C=1\x1b\\'),
  ('old-id',b'\x1b_Ga=p,i=1,C=1\x1b\\'),
  ('delete-N',b'\x1b_Ga=d,d=N,I=17\x1b\\'),
  ('put-fallback',b'\x1b_Ga=p,I=17,C=1\x1b\\'),
  ('both',b'\x1b_Ga=p,i=1,I=17,C=1\x1b\\'),
  ('query-I',b'\x1b_Ga=q,I=17,s=1,v=1;AQID/w==\x1b\\'),
 ]:x(name,data)

finally:termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
