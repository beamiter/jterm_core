import os,subprocess,pathlib,json,time
from PIL import ImageGrab
p=pathlib.Path('/tmp/jterm-icat-clear/partial');log=(p/'app.log').open('w');process=subprocess.Popen(['/tmp/jterm-kitty-compression/bin/kitty','--config','NONE','-o','linux_display_server=x11','-o','enable_audio_bell=no','-o','confirm_os_window_close=0','--title','partial-history-native','/usr/bin/python3',str(p/'child.py')],stdout=log,stderr=log,env=dict(os.environ,LIBGL_ALWAYS_SOFTWARE='1',XDG_RUNTIME_DIR='/tmp/jterm-kitty-compression/runtime',XDG_CACHE_HOME='/tmp/jterm-kitty-compression/cache'))
rows=[]
try:
 for n in range(3):
  until=time.monotonic()+10
  while not ((p/'state.json').exists() and json.loads((p/'state.json').read_text()).get('case')==n):assert time.monotonic()<until;time.sleep(.03)
  window=subprocess.check_output(['xdotool','search','--onlyvisible','--name','^partial-history-native$'],text=True).strip()
  if n==2:subprocess.run(['xdotool','windowfocus','--sync',window,'key','ctrl+shift+Home'],check=True)
  time.sleep(.25);g=dict(x.split('=',1)for x in subprocess.check_output(['xdotool','getwindowgeometry','--shell',window],text=True).splitlines());x,y,w,h=(int(g[k])for k in ['X','Y','WIDTH','HEIGHT']);im=ImageGrab.grab(bbox=(x,y,x+w,y+h),xdisplay=os.environ['DISPLAY']).convert('RGB');pixels=list(im.getdata());count=sum(v==(10,20,30)for v in pixels);im.save(p/f'stage-{n}.png');rows.append({'case':n,'exact_color_pixels':count});(p/f'done-{n}').touch()
 process.wait(timeout=5)
finally:
 if process.poll() is None:process.terminate();process.wait(timeout=5)
 (p/'pixels.json').write_text(json.dumps(rows,indent=2)+'\n');log.close()
