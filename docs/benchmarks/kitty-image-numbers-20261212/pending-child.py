import os,sys,tty,termios,time,select,pathlib,json,re
saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def x(name,data):
 os.write(1,data+b'\x1b[c');out=b'';until=time.monotonic()+5
 while not out.endswith(b'c'):assert select.select([0],[],[],max(0,until-time.monotonic()))[0],out;out+=os.read(0,65536)
 rows.append({'name':name,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[v.hex()for v in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
try:
 time.sleep(.5)
 for name,data in [
 ('prefix',b'\x1b_Ga=T,I=17,s=2,v=2,C=1,m=1;AQIDBAUG\x1b\\'),
 ('query-only-I',b'\x1b_Ga=q,I=99,s=1,v=1;AQID/w==\x1b\\'),
 ('conflict',b'\x1b_Ga=p,i=5,I=99\x1b\\'),
 ('feature',b'\x1b_Ga=q,i=71,e=d,d=n\x1b\\'),
 ('final',b'\x1b_G;BwgJCgsMDQ4PEA==\x1b\\'),
 ('put',b'\x1b_Ga=p,I=17,C=1\x1b\\'),
 ]:x(name,data)

finally:termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
