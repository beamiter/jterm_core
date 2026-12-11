import pathlib,subprocess,time,json,os,hashlib
p=pathlib.Path('/tmp/jterm-horizontal-wheel');out=p/'vte-final';out.mkdir();w=out/'witness';w.mkdir();log=(out/'application.log').open('w')
command=['dbus-run-session','--','/nix/store/4pkbr9qhdlmyng6rgxhc30d8zx18dg6v-vte-0.84.1/bin/vte-2.91','--title','jterm-vte-wheel','--no-context-menu','--','/usr/bin/python3',str(p/'wheel_witness-initial.py'),'witness',str(w)]
process=subprocess.Popen(command,stdout=log,stderr=log,env=dict(os.environ,GDK_BACKEND='x11',GTK_A11Y='none'));report={'command':command,'status':'failed'}
try:
 for n in range(4):
  end=time.monotonic()+10
  while not ((w/'state.json').exists() and json.loads((w/'state.json').read_text()).get('case')==n):assert time.monotonic()<end;time.sleep(.02)
  window=subprocess.check_output(['xdotool','search','--onlyvisible','--name','^jterm-vte-wheel$'],text=True).strip();
  if n==0:
   pid=int(subprocess.check_output(['xdotool','getwindowpid',window],text=True));report['window_pid']=pid;report['actual_executable']=os.readlink(f'/proc/{pid}/exe');report['actual_executable_sha256']=hashlib.sha256(pathlib.Path(f'/proc/{pid}/exe').read_bytes()).hexdigest()
  subprocess.run(['xdotool','windowfocus','--sync',window,'mousemove','--window',window,'200','200','click',str(n+4)],check=True)
  (w/'sent.json').write_text(json.dumps({'case':n}));f=w/f'case-{n:02d}.json'
  while not f.exists():assert time.monotonic()<end;time.sleep(.02)
  assert json.loads(f.read_text())['status']=='passed',json.loads(f.read_text())
 report['status']='passed';report['cases']=4
finally:
 process.terminate();process.wait(timeout=5);log.close();(out/'report.json').write_text(json.dumps(report,indent=2)+'\n')
