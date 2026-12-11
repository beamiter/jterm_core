import pathlib,os,subprocess,time,json,sys,hashlib
from PIL import ImageGrab
p=pathlib.Path('/tmp/jterm-named-history');variant=sys.argv[1];mode=sys.argv[2]if len(sys.argv)>2 else'move';out=p/('history-'+variant+('-'+mode if mode!='move'else''));out.mkdir(exist_ok=False);auth=out/'auth';auth.touch(mode=0o600);log=(out/'app.log').open('w');name='named-history-'+str(os.getpid());env=dict(os.environ,LIBGL_ALWAYS_SOFTWARE='1',XDG_RUNTIME_DIR='/tmp/jterm-kitty-compression/runtime',XDG_CACHE_HOME='/tmp/jterm-kitty-compression/cache')
if variant=='native':
 title='named-history-native';cmd=['/tmp/jterm-kitty-compression/bin/kitty','--config','NONE','-o','linux_display_server=x11','-o','enable_audio_bell=no','-o','confirm_os_window_close=0','-o','map=shift+page_up scroll_page_up','-o','map=shift+page_down scroll_page_down','--title',title,'/usr/bin/python3',str(p/'history-child.py'),str(out),mode]
else:
 title='Hosted pixel probe';lines=subprocess.check_output(['xauth','nlist',os.environ['DISPLAY']],text=True);subprocess.run(['xauth','-f',str(auth),'nmerge','-'],input=''.join('ffff'+v[4:]+'\n'for v in lines.splitlines()if v),text=True,check=True)
 binary='/tmp/jterm-placement-ids/native_pixel_probe-named-final'if variant=='before'else str(p/'native_pixel_probe-history-final')
 cmd=['docker','run','--rm','--name',name,'--network','none','--cpuset-cpus','16-23','--user','1000:1000','--entrypoint','dbus-run-session','-e','DISPLAY','-e','XAUTHORITY=/display-auth','-e','GDK_BACKEND=x11','-e','GTK_IM_MODULE=simple','-e','GTK_A11Y=none','-e','GSK_RENDERER=cairo','-v',str(auth)+':/display-auth:ro','-v','/tmp/.X11-unix:/tmp/.X11-unix:ro','-v',str(p)+':'+str(p),'-v','/tmp/jterm-placement-ids:/tmp/jterm-placement-ids:ro','five-gtk-sdk:ubuntu24-2ccc048','--',binary,str(out),'/usr/bin/python3',str(p/'history-child.py'),str(out),mode]
proc=subprocess.Popen(cmd,stdout=log,stderr=log,env=env);report={'variant':variant,'command':cmd,'captures':[]}
try:
 for stage in ['text-baseline','history-before','live-after','history-after','gone-live','history-after-clear']:
  end=time.monotonic()+15
  while not(out/'stage').exists()or(out/'stage').read_text()!=stage:assert time.monotonic()<end,stage;time.sleep(.03)
  window=subprocess.check_output(['xdotool','search','--onlyvisible','--name','^'+title+'$'],text=True).strip().splitlines()[-1];subprocess.run(['xdotool','windowfocus','--sync',window],check=True)
  history=stage.startswith('history-')
  if history:subprocess.run(['xdotool','key','shift+Page_Up'],check=True)
  time.sleep(.3);g=dict(v.split('=',1)for v in subprocess.check_output(['xdotool','getwindowgeometry','--shell',window],text=True).splitlines());x,y,w,h=(int(g[k])for k in ['X','Y','WIDTH','HEIGHT']);im=ImageGrab.grab(bbox=(x,y,x+w,y+h)).convert('RGB');im.save(out/(stage+'.png'));report['captures'].append({'stage':stage,'pure_green_pixels':sum(c==(0,255,0)for c in im.getdata())})
  if history and not(mode=='delete'and stage=='history-before'):subprocess.run(['xdotool','key','shift+Page_Down'],check=True);time.sleep(.15)
  (out/('go-'+stage)).touch()
 end=time.monotonic()+6
 while not(out/'replies.json').exists():assert time.monotonic()<end;time.sleep(.03)
finally:
 if variant!='native':subprocess.run(['docker','stop','--timeout','2',name],stdout=log,stderr=log)
 elif proc.poll()is None:proc.terminate()
 proc.wait(timeout=6);log.close();auth.unlink(missing_ok=True);(out/'report.json').write_text(json.dumps(report,indent=2)+'\n')
