import os,sys,time,select,termios,tty,pathlib,json,re
CASES=[dict(id='wheel-up',button=4,code=64,keys=[]),dict(id='wheel-down',button=5,code=65,keys=[]),dict(id='wheel-left',button=6,code=66,keys=[]),dict(id='wheel-right',button=7,code=67,keys=[])]
def save(path,value):path.write_text(json.dumps(value,indent=2)+'\n')
def witness(root):
 root.mkdir(exist_ok=True);saved=termios.tcgetattr(0);tty.setraw(0);cases=[];point=None
 save(root/'pty.json',dict(pid=os.getpid(),pgrp=os.getpgrp(),foreground_pgrp=os.tcgetpgrp(0)))
 try:
  for number,case in enumerate(CASES):
   record=dict(case=number,id=case['id']);os.write(1,b'\x1b[?1000;1006h\x1b[5n');out=b''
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
   expected=f'\x1b[<{case["code"]};{point[0]};{point[1]}M'.encode();record['expected_input_hex']=expected.hex();record['status']='passed' if actual==expected else 'failed';save(root/f'case-{number:02d}.json',record);cases.append(record)
   assert record['status']=='passed',record
  save(root/'result.json',dict(status='passed',cases=cases,point=point))
 finally:termios.tcsetattr(0,termios.TCSANOW,saved)
if __name__=='__main__':witness(pathlib.Path(sys.argv[2]))
