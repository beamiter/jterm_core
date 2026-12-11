import os,sys,pathlib,subprocess,time,json,hashlib
from PIL import ImageGrab
p=pathlib.Path('/tmp/jterm-icat-clear');variant='after';out=p/'partial-hosted';state=out;log=(out/'app.log').open('w');env=dict(os.environ,LIBGL_ALWAYS_SOFTWARE='1',XDG_RUNTIME_DIR='/tmp/jterm-kitty-compression/runtime',XDG_CACHE_HOME='/tmp/jterm-kitty-compression/cache');name='jterm-clear-pixel-'+str(os.getpid());auth=None
if variant=='native':cmd=['/tmp/jterm-kitty-compression/bin/kitty','--config','NONE','-o','linux_display_server=x11','-o','enable_audio_bell=no','-o','confirm_os_window_close=0','--title','icat-clear-native-pixels','/usr/bin/python3',str(out/'child.py')];title='icat-clear-native-pixels'
else:
 auth=out/'auth';auth.touch(mode=0o600);lines=subprocess.check_output(['xauth','nlist',os.environ['DISPLAY']],text=True);subprocess.run(['xauth','-f',str(auth),'nmerge','-'],input=''.join('ffff'+r[4:]+'\n'for r in lines.splitlines()if r),text=True,check=True)
 binary='/tmp/jterm-kitty-features/native_pixel_probe-after' if variant=='before' else '/tmp/jterm-icat-clear/native_pixel_probe-after';cmd=['docker','run','--rm','--name',name,'--network','none','--cpuset-cpus','16-23','--user','1000:1000','--entrypoint','dbus-run-session','-e','DISPLAY','-e','XAUTHORITY=/display-auth','-e','GDK_BACKEND=x11','-e','GTK_A11Y=none','-e','GSK_RENDERER=cairo','-v',f'{auth}:/display-auth:ro','-v','/tmp/.X11-unix:/tmp/.X11-unix:ro','-v',f'{p}:{p}','-v','/tmp/jterm-kitty-features:/tmp/jterm-kitty-features:ro','-v','/tmp/jterm-kitty-compression:/tmp/jterm-kitty-compression:ro','five-gtk-sdk:ubuntu24-2ccc048','--',binary,str(out),'/usr/bin/python3',str(out/'child.py')];title='Hosted pixel probe'
process=subprocess.Popen(cmd,stdout=log,stderr=log,env=env);rows=[]
try:
 for n in range(3):
  until=time.monotonic()+12
  while not ((state/'state.json').exists()and json.loads((state/'state.json').read_text()).get('case')==n):assert time.monotonic()<until;time.sleep(.03)
  window=subprocess.check_output(['xdotool','search','--onlyvisible','--name','^'+title+'$'],text=True).strip();
  if n==2:subprocess.run(['xdotool','windowfocus','--sync',window,'key','shift+Page_Up'],check=True)
  g=dict(x.split('=',1)for x in subprocess.check_output(['xdotool','getwindowgeometry','--shell',window],text=True).splitlines());x,y,w,h=(int(g[k])for k in ['X','Y','WIDTH','HEIGHT']);time.sleep(.25)
  while True:
   im=ImageGrab.grab(bbox=(x,y,x+w,y+h),xdisplay=os.environ['DISPLAY']).convert('RGB');count=sum((r,g,b)==(10,20,30) for r,g,b in im.getdata());want_positive=(n==0)
   if (count>0)==want_positive:break
   assert time.monotonic()<until,(variant,n,count);time.sleep(.05)
  file=out/f'stage-{n}.png';im.save(file);rows.append({'case':n,'exact_rgb_pixels':count,'grid_white_pixels':sum(v==(255,255,255) for v in im.crop((6,40,200,70)).getdata()),'png_sha256':hashlib.sha256(file.read_bytes()).hexdigest()});(state/f'done-{n}').touch()
 until=time.monotonic()+5
 while not(out/'key-report.json').exists():assert time.monotonic()<until;time.sleep(.03)
finally:
 if variant!='native':subprocess.run(['docker','stop','--timeout','2',name],stdout=log,stderr=log)
 elif process.poll()is None:process.terminate()
 process.wait(timeout=6);log.close()
 if auth:auth.unlink()
 (out/'report.json').write_text(json.dumps({'variant':variant,'command':cmd,'captures':rows},indent=2)+'\n')
