import os,pathlib,subprocess,time,json
from PIL import ImageGrab
p=pathlib.Path('/tmp/jterm-moving-offset/sizing-native-pixels');p.mkdir(exist_ok=True)
cmd=['/tmp/jterm-kitty-compression/bin/kitty','--config','NONE','-o','linux_display_server=x11','-o','enable_audio_bell=no','-o','confirm_os_window_close=0','/usr/bin/python3','/tmp/jterm-moving-offset/child.py',str(p)]
env=dict(os.environ,LIBGL_ALWAYS_SOFTWARE='1',XDG_RUNTIME_DIR='/tmp/jterm-kitty-compression/runtime',XDG_CACHE_HOME='/tmp/jterm-kitty-compression/cache');proc=subprocess.Popen(cmd,env=env,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL);out={}
try:
 for stage in ['whole','natural-offset','natural-clamp','columns-offset','columns-scroll','rows-crop-offset','rows-scroll','bottom']:
  end=time.monotonic()+12
  while not(p/'stage').exists() or (p/'stage').read_text()!=stage:assert time.monotonic()<end;time.sleep(.03)
  time.sleep(.3);im=ImageGrab.grab();im.save(p/(stage+'.png'));out[stage]={str(c):sum(v[:3]==c for v in im.getdata())for c in [(255,0,0),(0,255,0),(0,0,255),(255,255,0)]};(p/('go-'+stage)).touch()
 proc.wait(timeout=5)
finally:
 proc.terminate();(p/'pixels.json').write_text(json.dumps(out,indent=2)+'\n')
