import os,sys,tty,termios,time,select,pathlib,json,re,base64
p=pathlib.Path(sys.argv[1]); saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def send(n,data):
 os.write(1,b'\x1b[H'+data+b'\x1b[20;1H\x1b[c'); out=b''
 while not out.endswith(b'c'):
  assert select.select([0],[],[],5)[0];out+=os.read(0,65536)
 rows.append({'name':n,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[x.hex()for x in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
 (p/'stage').write_text(n)
 end=time.monotonic()+10
 while not(p/('go-'+n)).exists():assert time.monotonic()<end;time.sleep(.02)
try:
 time.sleep(1)
 send('text',b'\x1b[1;31;44mABCD\x1b[0m')
 send('upload',b'\x1b_Ga=t,i=7,s=64,v=64;'+base64.b64encode(bytes([0,255,0,255])*4096)+b'\x1b\\')
 send('put17',b'\x1b_Ga=p,i=7,p=17,C=1\x1b\\')
 send('put18',b'\x1b[1;12H\x1b_Ga=p,i=7,p=18,C=1\x1b\\')
 send('move17',b'\x1b[6;1H\x1b_Ga=p,i=7,p=17,C=1\x1b\\')
 send('delete17',b'\x1b_Ga=d,d=I,i=7,p=17\x1b\\')
 send('put19',b'\x1b[6;1H\x1b_Ga=p,i=7,p=19,C=1\x1b\\')
 send('delete18',b'\x1b_Ga=d,d=I,i=7,p=18\x1b\\')
 send('delete19',b'\x1b_Ga=d,d=I,i=7,p=19\x1b\\')
 send('missing',b'\x1b_Ga=p,i=7,p=20,C=1\x1b\\')
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);(p/'replies.json').write_text(json.dumps(rows,indent=2)+'\n')
