import os,sys,tty,termios,time,select,pathlib,json,re,base64
mode=sys.argv[2]if len(sys.argv)>2 else'move';p=pathlib.Path(sys.argv[1]);p.mkdir(exist_ok=True);saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def request(name,data):
 os.write(1,data+b'\x1b[c');out=b'';end=time.monotonic()+6
 while not out.endswith(b'c'):
  assert select.select([0],[],[],max(0,end-time.monotonic()))[0],out;out+=os.read(0,65536)
 graphics=re.findall(rb'\x1b_G.*?\x1b\\',out)
 extra=re.sub(rb'\x1b\[\?[0-9;]*c',b'',re.sub(rb'\x1b_G.*?\x1b\\',b'',out))
 rows.append({'name':name,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[v.hex()for v in graphics],'unexpected_key_input_hex':extra.hex()})
def stage(name):
 (p/'stage').write_text(name);end=time.monotonic()+12
 while not(p/('go-'+name)).exists():assert time.monotonic()<end;time.sleep(.02)
try:
 time.sleep(1)
 request('text',b'\x1b[?25l\x1b[H\x1b[1;31;44;4mABCD\x1b[0m');stage('text-baseline')
 request('upload',b'\x1b_Ga=t,i=7,s=64,v=64;'+base64.b64encode(bytes([0,255,0,255])*4096)+b'\x1b\\')
 request('history17',b'\x1b[H\x1b_Ga=p,i=7,p=17,C=1\x1b\\')
 request('scroll',b'\x1b[4S')
 request('visible18',b'\x1b[2;12H\x1b_Ga=p,i=7,p=18,C=1\x1b\\');stage('history-before')
 if mode=='delete':request('delete17',b'\x1b_Ga=d,d=I,i=7,p=17\x1b\\')
 elif mode=='retransmit':request('retransmit',b'\x1b[6;1H\x1b_Ga=T,i=7,p=19,s=64,v=64,C=1;'+base64.b64encode(bytes([0,0,255,255])*4096)+b'\x1b\\')
 else:request('move17',b'\x1b[6;1H\x1b_Ga=p,i=7,p=17,C=1\x1b\\')
 stage('live-after');stage('history-after')
 request('clear',b'\x1b_Ga=d,d=A\x1b\\')
 request('gone',b'\x1b_Ga=p,i=7,p=19,C=1\x1b\\');stage('gone-live');stage('history-after-clear')
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);(p/'replies.json').write_text(json.dumps(rows,indent=2)+'\n')
