import os,sys,tty,termios,time,select,pathlib,json,re
saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def x(name,data):
 os.write(1,data+b'\x1b[6n\x1b[c');out=b'';until=time.monotonic()+5
 while not out.endswith(b'c'):assert select.select([0],[],[],max(0,until-time.monotonic()))[0],out;out+=os.read(0,65536)
 rows.append({'name':name,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[v.hex()for v in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
try:
 time.sleep(.5)
 for action in ['p','T']:
  for crop in ['x=2','y=2','x=4294967295','x=2,y=2']:
   for geometry in ['',',c=2,r=2',',c=2',',r=2']:
    for cursor in [0,1]:
     ident=100+len(rows)
     x('seed',f'\x1b[3;5H\x1b_Ga=T,i={ident},s=2,v=2,c=2,r=2,C=1;AQIDBAUGBwgJCgsMDQ4PEA==\x1b\\'.encode())
     payload=';AQIDBAUGBwgJCgsMDQ4PEA==' if action=='T' else ''
     dims=',s=2,v=2'if action=='T'else''
     x(f'{action}-{crop}-{geometry}-C{cursor}',f'\x1b[3;5H\x1b_Ga={action},i={ident},{crop}{geometry},C={cursor}{dims}{payload}\x1b\\'.encode())
     x('whole-followup',f'\x1b[3;5H\x1b_Ga=p,i={ident},c=2,r=2,C=1\x1b\\'.encode())

finally:termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
