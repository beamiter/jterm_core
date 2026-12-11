import os,sys,tty,termios,time,select,pathlib,json,re
saved=termios.tcgetattr(0);tty.setraw(0);records=[]
def read(end):
 out=b'';until=time.monotonic()+5
 while not out.endswith(end):
  assert select.select([0],[],[],max(0,until-time.monotonic()))[0],out;out+=os.read(0,65536)
 return out
def barrier(data):os.write(1,data+b'\x1b[5n');return read(b'n')
def cmd(name,control,data=b'AQID/w=='):
 packet=b'\x1b_G'+control.encode()+b';'+data+b'\x1b\\';os.write(1,packet);reply=read(b'\x1b\\');records.append({'name':name,'input_hex':packet.hex(),'reply_hex':reply.hex()});return reply
def reset():barrier(b'\x1bc\x1b[?25l')
try:
 time.sleep(.5)
 for n,selector in enumerate(['','a','A']):
  reset();base=101+n*10;cmd(selector+'-display',f'a=T,i={base},s=1,v=1,C=1');cmd(selector+'-unplaced',f'a=t,i={base+1},s=1,v=1')
  deletion=b'\x1b_Ga=d'+(f',d={selector}'.encode() if selector else b'')+b'\x1b\\';records.append({'name':selector+'-delete','input_hex':deletion.hex(),'reply_hex':barrier(deletion).hex()})
  cmd(selector+'-replace-visible',f'a=p,i={base},C=1',b'');cmd(selector+'-place-unplaced',f'a=p,i={base+1},C=1',b'')
 reset();cmd('primary-display','a=T,i=201,s=1,v=1,C=1');barrier(b'\x1b[?1049h');cmd('alternate-display','a=T,i=202,s=1,v=1,C=1');barrier(b'\x1b_Ga=d,d=A\x1b\\');cmd('alternate-replace','a=p,i=202,C=1',b'');barrier(b'\x1b[?1049l');cmd('primary-replace','a=p,i=201,C=1',b'')
 reset();rows=os.get_terminal_size(0).lines;cmd('history-display','a=T,i=301,s=1,v=1,C=1');barrier(b'\r\n'*(rows+3));barrier(b'\x1b_Ga=d,d=A\x1b\\');cmd('history-replace','a=p,i=301,C=1',b'')
 reset();cmd('partial-history-display','a=T,i=302,s=1,v=1,c=1,r=4,C=1');barrier(f'\x1b[{rows};1H'.encode()+b'\r\n'*2);barrier(b'\x1b_Ga=d,d=A\x1b\\');cmd('partial-history-replace','a=p,i=302,C=1',b'')
 reset();cmd('shared-history-display','a=T,i=303,s=1,v=1,C=1');barrier(b'\r\n'*(rows+3));cmd('shared-active-place','a=p,i=303,C=1',b'');barrier(b'\x1b_Ga=d,d=A\x1b\\');cmd('shared-history-replace','a=p,i=303,C=1',b'')
 reset();barrier(b'\x1b_Ga=T,i=401,s=1,v=1,C=1,m=1;AQID\x1b\\');barrier(b'\x1b_Ga=d,d=A\x1b\\');packet=b'\x1b_G;BA==\x1b\\\x1b[c';os.write(1,packet);records.append({'name':'pending-after-clear','input_hex':packet.hex(),'reply_hex':read(b'c').hex()});cmd('pending-replace','a=p,i=401,C=1',b'')
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(records,indent=2)+'\n')
