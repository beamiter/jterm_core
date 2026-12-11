import os,tty,termios,select,time,json,pathlib
packet=(b'\x1b[2;3HX\x1b]10;red;LightGoldenrodYellow;gray50\x07'
        b'\x1b]4;1;RebeccaPurple\x07\x1b]10;?;?;?\x07\x1b]4;1;?\x07\x1b[6n')
saved=termios.tcgetattr(0);tty.setraw(0);response=b''
try:
 os.write(1,packet);deadline=time.monotonic()+3
 while not response.endswith(b'R'):
  assert select.select([0],[],[],max(0,deadline-time.monotonic()))[0],response
  response+=os.read(0,4096)
finally:
 termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path('/tmp/jterm-control-probe/color-roles-xterm411.json').write_text(json.dumps({'input_hex':packet.hex(),'response_hex':response.hex()},indent=2)+'\n')
