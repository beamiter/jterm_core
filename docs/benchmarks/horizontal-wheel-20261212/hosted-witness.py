import os,sys,time,select,termios,tty,pathlib,json,re
CASES=[]
for phase,setup,kind in [
 ('sgr',b'\x1b[?1049;1005;1015;1016l\x1b[?1000;1006h','sgr'),
 ('legacy',b'\x1b[?1006;1005;1015;1016l\x1b[?1000h','legacy'),
 ('utf8',b'\x1b[?1006;1015;1016l\x1b[?1000;1005h','legacy'),
 ('urxvt',b'\x1b[?1005;1006;1016l\x1b[?1000;1015h','urxvt'),
 ('alternate-cursor',b'\x1b[?1000;1l\x1b[?1049;1007h','cursor'),
 ('alternate-application-cursor',b'\x1b[?1h','application-cursor')]:
 for button in range(4,8):CASES.append(dict(id=f'{phase}-{button}',button=button,code=60+button,keys=[],setup=setup,kind=kind))
CASES += [dict(id='generation-round-trip',button=6,code=66,keys=[],setup=b'\x1b[?1049;1000l\x1b[?1000;1006h',kind='sgr'),
 dict(id='focus-cycle-horizontal',button=7,code=67,keys=[],setup=b'',kind='sgr',focus_cycle=True),
 dict(id='shift-wheel-host-routing',button=6,code=66,keys=[],setup=b'',kind='none',modifier='Shift_L'),
 dict(id='ctrl-wheel-host-routing',button=4,code=64,keys=[],setup=b'',kind='none',modifier='Control_L')]

def save(path,value):path.write_text(json.dumps(value,indent=2)+'\n')
def witness(root):
 root.mkdir(exist_ok=True);saved=termios.tcgetattr(0);tty.setraw(0);cases=[];point=None
 save(root/'pty.json',dict(pid=os.getpid(),pgrp=os.getpgrp(),foreground_pgrp=os.tcgetpgrp(0)))
 try:
  for number,case in enumerate(CASES):
   record=dict(case=number,id=case['id']);os.write(1,case.get('setup',b'')+b'\x1b[5n');out=b''
   while not out.endswith(b'\x1b[0n'):
    assert select.select([0],[],[],5)[0],out;out+=os.read(0,4096)
   assert out==b'\x1b[0n',out;save(root/'state.json',dict(case=number,status='ready'))
   deadline=time.monotonic()+10
   while not ((root/'sent.json').exists() and json.loads((root/'sent.json').read_text()).get('case')==number):
    assert time.monotonic()<deadline;time.sleep(.02)
   actual=b''
   while select.select([0],[],[],.2)[0]:actual+=os.read(0,4096)
   record['actual_input_hex']=actual.hex();match=re.fullmatch(rb'\x1b\[<(\d+);(\d+);(\d+)M',actual)
   if point is None:
    assert match and int(match[1])==64,actual;point=(int(match[2]),int(match[3]))
   kind=case.get('kind','sgr')
   if kind=='sgr':expected=f'\x1b[<{case["code"]};{point[0]};{point[1]}M'.encode()
   elif kind=='legacy':expected=b'\x1b[M'+bytes((case['code']+32,point[0]+32,point[1]+32))
   elif kind=='urxvt':expected=f'\x1b[{case["code"]+32};{point[0]};{point[1]}M'.encode()
   elif kind in ('cursor','application-cursor'):
    expected=(b'\x1b[' if kind=='cursor' else b'\x1bO')+(b'A' if case['button']==4 else b'B') if case['button'] in (4,5) else b''
   else:expected=b''
   record['expected_input_hex']=expected.hex();record['status']='passed' if actual==expected else 'failed';save(root/f'case-{number:02d}.json',record);cases.append(record)
   assert record['status']=='passed',record
  save(root/'result.json',dict(status='passed',cases=cases,point=point))
 finally:termios.tcsetattr(0,termios.TCSANOW,saved)
if __name__=='__main__':witness(pathlib.Path(sys.argv[2]))
