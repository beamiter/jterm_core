import pathlib,subprocess,os,time,json,hashlib,shutil
p=pathlib.Path('/tmp/jterm-kitty-compression');root=p/'hosted-root';root.mkdir(exist_ok=True);auth=p/'display-auth';auth.touch(mode=0o600)
records=subprocess.check_output(['xauth','nlist',os.environ['DISPLAY']],text=True);subprocess.run(['xauth','-f',str(auth),'nmerge','-'],input=''.join('ffff'+r[4:]+'\n' for r in records.splitlines() if r),text=True,check=True)
shutil.copyfile(p/'native_pixel_probe-final',p/'native_pixel_probe');(p/'native_pixel_probe').chmod(0o755)
name='jterm-graphics-research-'+str(os.getpid());cmd=['docker','run','--rm','--name',name,'--network','none','--pid','host','--cpuset-cpus','10','--user','1000:1000','--entrypoint','dbus-run-session','-e','DISPLAY','-e','XAUTHORITY=/display-auth','-e','GDK_BACKEND=x11','-e','GTK_IM_MODULE=simple','-e','GTK_A11Y=none','-e','GSK_RENDERER=cairo','-v',f'{auth}:/display-auth:ro','-v','/tmp/.X11-unix:/tmp/.X11-unix:ro','-v',f'{p}:{p}','five-gtk-sdk:ubuntu24-2ccc048','--',str(p/'native_pixel_probe'),str(root),'/usr/bin/python3',str(p/'render-final-child.py'),str(p/'render-final-replies.json')]
log=(p/'render-final.log').open('w');proc=subprocess.Popen(cmd,stdout=log,stderr=log);report={'command':cmd,'binary_sha256':hashlib.sha256((p/'native_pixel_probe').read_bytes()).hexdigest()}
try:
 from PIL import ImageGrab
 report['captures']=[]
 for case in range(2):
  end=time.monotonic()+10
  while not ((p/'render-final-state.json').exists() and json.loads((p/'render-final-state.json').read_text()).get('case')==case):assert time.monotonic()<end;time.sleep(.03)
  window=subprocess.check_output(['xdotool','search','--onlyvisible','--name','^Hosted pixel probe$'],text=True).strip();geometry=dict(x.split('=',1) for x in subprocess.check_output(['xdotool','getwindowgeometry','--shell',window],text=True).splitlines());x,y,w,h=(int(geometry[k]) for k in ['X','Y','WIDTH','HEIGHT'])
  color=tuple(json.loads((p/'render-final-state.json').read_text())['color'])
  while True:
   im=ImageGrab.grab(bbox=(x,y,x+w,y+h),xdisplay=os.environ['DISPLAY']).convert('RGB');pixels=list(im.getdata());positions=[(i%w,i//w) for i,v in enumerate(pixels) if v==color]
   if len(positions)>=4:break
   assert time.monotonic()<end,(case,color,len(positions));time.sleep(.05)
  path=p/f'render-final-{case}.png';im.save(path);report['captures'].append({'case':case,'rgb':color,'pixels':len(positions),'bounds':[min(a for a,b in positions),min(b for a,b in positions),max(a for a,b in positions),max(b for a,b in positions)],'png_sha256':hashlib.sha256(path.read_bytes()).hexdigest()});(p/f'captured-final-{case}').touch()
 end=time.monotonic()+5
 while not (p/'render-final-replies.json').exists():assert time.monotonic()<end;time.sleep(.03)
 report['queries']=json.loads((p/'render-final-replies.json').read_text())
finally:
 subprocess.run(['docker','stop','--timeout','2',name],stdout=log,stderr=log);proc.wait(timeout=6);log.close();auth.unlink();(p/'render-final-report.json').write_text(json.dumps(report,indent=2)+'\n')
