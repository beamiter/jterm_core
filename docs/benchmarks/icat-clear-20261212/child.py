import os,sys,tty,termios,time,select,pathlib,json,subprocess,zlib,base64
p=pathlib.Path('/tmp/jterm-icat-clear');saved=termios.tcgetattr(0);tty.setraw(0);records=[]
def read_until(end):
 out=b'';deadline=time.monotonic()+5
 while not out.endswith(end):
  assert select.select([0],[],[],max(0,deadline-time.monotonic()))[0],out
  out+=os.read(0,4096)
 return out
try:
 time.sleep(.5);raw=bytes([10,20,30,255])*4096
 packet=b'\x1b[?25l\x1b[H\x1b_Ga=T,i=77,s=64,v=64,C=1,o=z;'+base64.b64encode(zlib.compress(raw))+b'\x1b\\';os.write(1,packet);reply=read_until(b'\x1b\\');records.append({'stage':'display','input_hex':packet.hex(),'reply_hex':reply.hex()});assert reply==b'\x1b_Gi=77;OK\x1b\\',reply
 env=dict(os.environ,TERM='xterm-kitty',KITTY_WINDOW_ID='1');status=subprocess.run(['/tmp/jterm-kitty-compression/bin/kitten','icat','--clear','--transfer-mode=stream'],env=env,timeout=5).returncode
 os.write(1,b'\x1b[5n');barrier=read_until(b'n');assert barrier==b'\x1b[0n',barrier
 records.append({'stage':'real-icat-clear','exit':status,'captured_client_hex':(p/'client.bin').read_bytes().hex(),'barrier_hex':barrier.hex()})
 packet=b'\x1b_Ga=p,i=77,C=1\x1b\\';os.write(1,packet);reply=read_until(b'\x1b\\');records.append({'stage':'re-place-after-clear','input_hex':packet.hex(),'reply_hex':reply.hex()})
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(records,indent=2)+'\n')
