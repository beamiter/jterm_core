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
 colors=[bytes([255,0,0,255]),bytes([0,255,0,255]),bytes([0,0,255,255]),bytes([255,255,0,255])]
 pixels=b''.join(colors[(y>=32)*2+(x>=32)]for y in range(64)for x in range(64))
 encoded=base64.b64encode(pixels);cut=len(encoded)//2
 send('prefix',b'\x1b_Ga=T,i=77,s=64,v=64,c=4,r=4,C=1,m=1;'+encoded[:cut]+b'\x1b\\')
 send('query',b'\x1b_Ga=q,i=71,e=T,s=64,v=64,x=32,y=32,w=32,h=32;not-base64\x1b\\')
 send('whole',b'\x1b_G;'+encoded[cut:]+b'\x1b\\')
 send('crop',b'\x1b_Ga=p,i=77,x=32,y=32,w=32,h=32,c=4,r=4,C=1\x1b\\')
 send('right',b'\x1b_Ga=p,i=77,x=32,w=32,c=4,r=4,C=1\x1b\\')
 send('scroll',b'\x1b[2S')
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);(p/'replies.json').write_text(json.dumps(rows,indent=2)+'\n')
