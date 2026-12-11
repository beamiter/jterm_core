import os,sys,tty,termios,time,select,pathlib,json,re,base64
p=pathlib.Path(sys.argv[1]); saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def send(n,data):
 os.write(1,b'\x1b[H'+data+b'\x1b[c'); out=b''
 while not out.endswith(b'c'):
  assert select.select([0],[],[],5)[0];out+=os.read(0,65536)
 rows.append({'name':n,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[x.hex()for x in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
 (p/'stage').write_text(n)
 end=time.monotonic()+10
 while not(p/('go-'+n)).exists():assert time.monotonic()<end;time.sleep(.02)
try:
 time.sleep(1)
 packets=json.loads((pathlib.Path(__file__).parent/'client-packets.json').read_text())
 packet=lambda color:b''.join(bytes.fromhex(x)for x in packets[color])
 send('upload-old',packet('red'))
 send('upload-new',packet('blue'))
 send('put-new',b'\x1b_Ga=p,I=17,C=1\x1b\\')
 send('soft-delete',b'\x1b_Ga=d,d=n,I=17\x1b\\')
 send('put-new-again',b'\x1b_Ga=p,I=17,C=1\x1b\\')
 send('hard-delete',b'\x1b_Ga=d,d=N,I=17\x1b\\')
 send('fallback-old',b'\x1b_Ga=p,I=17,C=1\x1b\\')
 send('upload-newest',packet('green'))
 send('replace-old-id',b'\x1b_Ga=t,i=1,s=64,v=64;'+base64.b64encode(bytes([255,255,0,255])*4096)+b'\x1b\\')
 send('put-latest',b'\x1b_Ga=p,I=17,C=1\x1b\\')
 send('delete-latest',b'\x1b_Ga=d,d=N,I=17\x1b\\')
 send('put-inherited',b'\x1b_Ga=p,I=17,C=1\x1b\\')
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);(p/'replies.json').write_text(json.dumps(rows,indent=2)+'\n')
