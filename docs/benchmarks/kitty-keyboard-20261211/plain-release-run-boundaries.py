import hashlib,json,os,pathlib,runpy,subprocess,time
p=pathlib.Path('/tmp/jterm-printable-release');out=p/'boundaries';out.mkdir();witness=out/'keyboard-protocol';witness.mkdir()
h=runpy.run_path('/home/ubuntu/projects/jterm_core/scripts/terminal-performance/gtk-x11-keyboard.py');oracle=runpy.run_path(str(p/'keyboard_release_boundaries.py'))
auth=out/'auth';auth.touch(mode=0o600);records=subprocess.check_output(['xauth','nlist',os.environ['DISPLAY']],text=True);wild=''.join('ffff'+line[4:]+'\n' for line in records.splitlines() if line);subprocess.run(['xauth','-f',str(auth),'nmerge','-'],input=wild,text=True,check=True)
name='jterm-kitty-event-'+str(os.getpid());command=['docker','run','--rm','--name',name,'--network','none','--pid','host','--cpuset-cpus','10','--user','1000:1000','--entrypoint','dbus-run-session','-e','DISPLAY','-e','XAUTHORITY=/display-auth','-e','GDK_BACKEND=x11','-e','GTK_IM_MODULE=simple','-e','GTK_A11Y=none','-e','GSK_RENDERER=cairo','-v',f'{auth}:/display-auth:ro','-v','/tmp/.X11-unix:/tmp/.X11-unix:ro','-v',f'{p}:{p}','five-gtk-sdk:ubuntu24-2ccc048','--',str(p/'native_pixel_probe'),str(out),'/usr/bin/python3',str(p/'keyboard_release_boundaries.py'),'witness',str(witness),'--physical-modifiers']
report={'status':'failed','scope':'Fresh Hosted RuntimeShell and TerminalPane, private Xvfb, XTEST keyboard events to foreground PTY','command':command,'binary_sha256':hashlib.sha256((p/'native_pixel_probe').read_bytes()).hexdigest(),'oracle_sha256':hashlib.sha256((p/'keyboard_release_boundaries.py').read_bytes()).hexdigest()}
log=(out/'application.log').open('w');process=subprocess.Popen(command,stdout=log,stderr=log)
def key(*args):return subprocess.check_output(['xdotool',*args],text=True,timeout=5)
def ready(n):
 f=witness/'state.json'
 if not f.exists():return False
 state=json.loads(f.read_text())
 if state.get('status')=='failed':raise RuntimeError(state)
 return state=={'case':n,'status':'ready'}
try:
 report['repeat']=h['configure_repeat']()
 window=h['wait'](lambda:subprocess.run(['xdotool','search','--onlyvisible','--name','^Hosted pixel probe$'],text=True,capture_output=True).stdout.strip(),'no Hosted window')
 key('windowfocus','--sync',window)
 report['window_pid']=int(key('getwindowpid',window));report['actual_binary_sha256']=hashlib.sha256(pathlib.Path(f'/proc/{report["window_pid"]}/exe').read_bytes()).hexdigest();assert report['actual_binary_sha256']==report['binary_sha256']
 for n,case in enumerate(oracle['CASES']):
  h['wait'](lambda:ready(n),'no mode '+case['id'])
  if n==0:
   report['pty']=json.loads((witness/'pty.json').read_text());assert report['pty']['pgrp']==report['pty']['foreground_pgrp']
  if layout:=case.get('x11_layout'):
   subprocess.run(['setxkbmap','-layout',layout],check=True);time.sleep(.05)
   report.setdefault('layouts',[]).append({'case':n,'requested':layout,'observed':subprocess.check_output(['setxkbmap','-query'],text=True)})
  if 'repeat_enabled' in case:
   subprocess.run(['xset','r','on' if case['repeat_enabled'] else 'off'],check=True)
  if case.get('focus_cycle'):
   aux=subprocess.Popen(['xmessage','-title','jterm-focus-boundary','-buttons','OK:0','-timeout','5','focus boundary'],stdout=log,stderr=log)
   other=h['wait'](lambda:subprocess.run(['xdotool','search','--onlyvisible','--name','^jterm-focus-boundary$'],text=True,capture_output=True).stdout.strip(),'no focus boundary window')
   key('windowfocus','--sync',other);time.sleep(.08);key('windowfocus','--sync',window);time.sleep(.08)
   aux.terminate();aux.wait(timeout=5);report['focus_cycle_window']=other
  if case.get('press_only'):key('keydown',case['press_only'])
  if case.get('release_only'):key('keyup',case['release_only'])
  for combo in case['keys']:
   *modifiers,symbol=combo.split('+');sequence=[]
   for modifier in modifiers:sequence.extend(['keydown',modifier])
   sequence.extend(['keydown',symbol,'keyup',symbol])
   for modifier in reversed(modifiers):sequence.extend(['keyup',modifier])
   key(*sequence)
  if case.get('hold'):key('keydown','--clearmodifiers',case['hold'],'sleep','0.90','keyup',case['hold'])
  if case.get('physical_shift_a'):key('keydown','Shift_L','keydown','a','sleep','0.04','keyup','a','keyup','Shift_L')
  oracle['save'](witness/'sent.json',{'case':n});result=witness/f'case-{n:02d}.json';h['wait'](result.exists,'no bytes '+case['id']);actual=json.loads(result.read_text());assert actual['status']=='passed',actual
 h['wait']((witness/'result.json').exists,'no final result');report['cases']=len(oracle['CASES']);report['status']='passed'
except Exception as e:report['error']=repr(e);raise
finally:
 subprocess.run(['docker','stop','--timeout','2',name],stdout=log,stderr=log,timeout=6);process.wait(timeout=6);auth.unlink();(out/'report.json').write_text(json.dumps(report,indent=2)+'\n');log.close();print(json.dumps(report))
