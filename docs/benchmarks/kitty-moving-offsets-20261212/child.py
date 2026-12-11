import os,sys,tty,termios,time,select,pathlib,json,re,base64,fcntl,struct
p=pathlib.Path(sys.argv[1]); saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def send(n,data):
 os.write(1,b'\x1b[H'+data+b'\x1b[6n\x1b[c'); out=b''
 while not out.endswith(b'c'):
  assert select.select([0],[],[],5)[0];out+=os.read(0,65536)
 rows.append({'screen_size':list(struct.unpack('HHHH',fcntl.ioctl(0,termios.TIOCGWINSZ,b'\0'*8))), 'name':n,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[x.hex()for x in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
 (p/'stage').write_text(n)
 end=time.monotonic()+10
 while not(p/('go-'+n)).exists():assert time.monotonic()<end;time.sleep(.02)
try:
 time.sleep(1)
 colors=[bytes([255,0,0,255]),bytes([0,255,0,255]),bytes([0,0,255,255]),bytes([255,255,0,255])]
 pixels=b''.join(colors[(y>=32)*2+(x>=32)]for y in range(64)for x in range(64))
 send('whole',b'\x1b_Ga=T,i=77,s=64,v=64,C=0;'+base64.b64encode(pixels)+b'\x1b\\')
 send('natural-offset',b'\x1b_Ga=d,d=i,i=77\x1b\\\x1b_Ga=p,i=77,X=3,Y=4,C=0\x1b\\')
 send('natural-clamp',b'\x1b_Ga=d,d=i,i=77\x1b\\\x1b_Ga=p,i=77,X=999,Y=999,C=0\x1b\\')
 send('columns-offset',b'\x1b_Ga=d,d=i,i=77\x1b\\\x1b_Ga=p,i=77,c=3,X=3,Y=4,C=0\x1b\\')
 send('columns-scroll',b'\x1b[S')
 send('rows-crop-offset',b'\x1b_Ga=d,d=i,i=77\x1b\\\x1b_Ga=p,i=77,r=2,w=32,h=64,X=3,Y=4,C=0\x1b\\')
 send('rows-scroll',b'\x1b[S')
 screen_rows=struct.unpack('HHHH',fcntl.ioctl(0,termios.TIOCGWINSZ,b'\0'*8))[0]
 send('bottom',f'\x1b_Ga=d,d=i,i=77\x1b\\\x1b[{screen_rows};5H\x1b_Ga=p,i=77,c=3,X=3,Y=4,C=0\x1b\\'.encode())
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);(p/'replies.json').write_text(json.dumps(rows,indent=2)+'\n')
