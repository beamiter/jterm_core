import pathlib,subprocess,os,time,json,hashlib,shutil
p=pathlib.Path('/tmp/jterm-image-number');(p/'before-gtk-pixels').mkdir(exist_ok=True);root=p/'hosted-root';root.mkdir(exist_ok=True);auth=p/'display-auth';auth.touch(mode=0o600)
records=subprocess.check_output(['xauth','nlist',os.environ['DISPLAY']],text=True);subprocess.run(['xauth','-f',str(auth),'nmerge','-'],input=''.join('ffff'+r[4:]+'\n' for r in records.splitlines() if r),text=True,check=True)
shutil.copyfile('/tmp/jterm-moving-offset/native_pixel_probe-moving-offset',p/'native_pixel_probe');(p/'native_pixel_probe').chmod(0o755)
name='jterm-graphics-research-'+str(os.getpid());cmd=['docker','run','--rm','--name',name,'--network','none','--pid','host','--cpuset-cpus','16-23','--user','1000:1000','--entrypoint','dbus-run-session','-e','DISPLAY','-e','XAUTHORITY=/display-auth','-e','GDK_BACKEND=x11','-e','GTK_IM_MODULE=simple','-e','GTK_A11Y=none','-e','GSK_RENDERER=cairo','-v',f'{auth}:/display-auth:ro','-v','/tmp/.X11-unix:/tmp/.X11-unix:ro','-v',f'{p}:{p}','-v','/tmp/jterm-kitty-compression:/tmp/jterm-kitty-compression:ro','five-gtk-sdk:ubuntu24-2ccc048','--',str(p/'native_pixel_probe'),str(root),'/usr/bin/python3',str(p/'pixel-child.py'),str(p/'before-gtk-pixels')]
log=(p/'hosted-final.log').open('w');proc=subprocess.Popen(cmd,stdout=log,stderr=log);report={'command':cmd,'binary_sha256':hashlib.sha256((p/'native_pixel_probe').read_bytes()).hexdigest()}
try:
 from PIL import ImageGrab
 pixels={}
 for stage in ['upload-old','upload-new','put-new','soft-delete','put-new-again','hard-delete','fallback-old','upload-newest','replace-old-id','put-latest','delete-latest','put-inherited']:
  end=time.monotonic()+12
  while not(p/'before-gtk-pixels'/'stage').exists() or (p/'before-gtk-pixels'/'stage').read_text()!=stage:assert time.monotonic()<end;time.sleep(.03)
  time.sleep(.3);im=ImageGrab.grab();im.save(p/'before-gtk-pixels'/(stage+'.png'));pixels[stage]={str(c):sum(v[:3]==c for v in im.getdata())for c in [(255,0,0),(0,255,0),(0,0,255),(255,255,0)]};(p/'before-gtk-pixels'/('go-'+stage)).touch()
 report['pixels']=pixels
 time.sleep(.2)
 report['queries']=json.loads((p/'before-gtk-pixels'/'replies.json').read_text())

finally:
 subprocess.run(['docker','stop','--timeout','2',name],stdout=log,stderr=log);proc.wait(timeout=6);log.close();auth.unlink();(p/'before-gtk-report.json').write_text(json.dumps(report,indent=2)+'\n')
