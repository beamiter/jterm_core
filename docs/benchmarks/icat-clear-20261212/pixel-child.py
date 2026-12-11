import os,sys,tty,termios,time,select,pathlib,json,subprocess,zlib,base64
p=pathlib.Path(sys.argv[2]);p.mkdir(exist_ok=True);saved=termios.tcgetattr(0);tty.setraw(0);records=[]
def read(end):
 out=b'';until=time.monotonic()+8
 while not out.endswith(end):assert select.select([0],[],[],max(0,until-time.monotonic()))[0],out;out+=os.read(0,4096)
 return out
def stage(n):
 (p/'state.json').write_text(json.dumps({'case':n}));until=time.monotonic()+10
 while not (p/f'done-{n}').exists():assert time.monotonic()<until;time.sleep(.03)
try:
 time.sleep(.5);raw=bytes([10,20,30,255])*4096;packet=b'\x1b[?25l\x1b[H\x1b_Ga=T,i=77,s=64,v=64,C=1,o=z;'+base64.b64encode(zlib.compress(raw))+b'\x1b\\';os.write(1,packet);reply=read(b'\x1b\\');assert reply==b'\x1b_Gi=77;OK\x1b\\',reply;records.append({'display_hex':packet.hex(),'reply_hex':reply.hex()});stage(0)
 env=dict(os.environ,TERM='xterm-kitty',KITTY_WINDOW_ID='1');status=subprocess.run(['/tmp/jterm-kitty-compression/bin/kitten','icat','--clear','--transfer-mode=stream'],env=env,timeout=5).returncode;assert status==0,status
 os.write(1,b'\x1b[5n');assert read(b'n')==b'\x1b[0n';records.append({'client_exit':status});stage(1)
finally:termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(records,indent=2)+'\n')
