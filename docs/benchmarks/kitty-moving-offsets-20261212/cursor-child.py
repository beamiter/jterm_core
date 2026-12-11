import os,sys,tty,termios,time,select,pathlib,json,re
saved=termios.tcgetattr(0);tty.setraw(0);rows=[]
def x(name,data):
 os.write(1,data+b'\x1b[6n\x1b[c');out=b'';until=time.monotonic()+5
 while not out.endswith(b'c'):assert select.select([0],[],[],max(0,until-time.monotonic()))[0],out;out+=os.read(0,65536)
 rows.append({'name':name,'input_hex':data.hex(),'reply_hex':out.hex(),'graphics_hex':[v.hex()for v in re.findall(rb'\x1b_G.*?\x1b\\',out)]})
try:
 time.sleep(.5)
 for action in ['T','p']:
  for mode in ['C=0,','']:
   for layout in ['X=3,Y=4','X=4294967295,Y=4294967295','c=3,X=3,Y=4','r=2,w=1,h=2,X=3,Y=4']:
    for quiet in [0,1,2]:
     if action=='p':x('upload',b'\x1b_Ga=t,i=77,s=2,v=2;AQIDBAUGBwgJCgsMDQ4PEA==\x1b\\')
     data=',s=2,v=2;AQIDBAUGBwgJCgsMDQ4PEA==' if action=='T'else''
     x(action+'-'+(mode or 'default')+layout+'-q'+str(quiet),f'\x1b[3;5H\x1b_Ga={action},i=77,{mode}q={quiet},{layout}{data}\x1b\\'.encode())

finally:termios.tcsetattr(0,termios.TCSANOW,saved);pathlib.Path(sys.argv[1]).write_text(json.dumps(rows,indent=2)+'\n')
