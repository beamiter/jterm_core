from pathlib import Path
import runpy,subprocess,json,os,time,gzip,hashlib
p=Path(__file__).parent;root=Path('/home/ubuntu/projects/jterm_core');projection=runpy.run_path(str(root/'scripts/terminal-performance/libvte-unicode-compare.py'));compare=runpy.run_path(str(root/'scripts/terminal-performance/styled-app-compare.py'))['compare'];base=Path(Path('/tmp/jterm-ascii-proof-path').read_text().strip())
bins={'jterm':base/'git-final-ordinary','ghostty':Path('/tmp/jterm-ghostty-tip-audit/ghostty-tip'),'libvte':Path('/nix/store/sz7gyy4p0gcxv20c4km8dmvnjjr8qlas-jterm-libvte-unicode-peer/bin/libvte-peer')};x=subprocess.Popen(['Xvfb',':171','-screen','0','1280x1024x24','-nolisten','tcp'],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
try:
 for _ in range(300):
  if Path('/tmp/.X11-unix/X171').exists():break
  time.sleep(.01)
 report={'scope':'one captured actual cargo-tree PTY output, one replay; conformance only','binary_sha256':{k:hashlib.sha256(v.read_bytes()).hexdigest() for k,v in bins.items()},'results':{}}
 for saved in [0,360]:
  states={};extra={};meta={}
  for name,binary in bins.items():
   limit=saved+40 if name=='libvte' and saved else saved
   cmd=[str(binary),str(p/'cargo-tree.bin'),'1',str(limit)]
   if name=='ghostty':cmd+=['--grapheme-mode=on']
   env={**os.environ,'DISPLAY':':171','GDK_BACKEND':'x11','NO_AT_BRIDGE':'1'}
   raw=subprocess.check_output(cmd,text=True,env=env);meta[name],states[name],extra[name]=projection['parse'](raw)
   with gzip.open(p/f'{saved}-{name}.txt.gz','wt') as f:f.write(raw)
  report['results'][str(saved)]={'observed_rows':{k:s['history_rows'] for k,s in states.items()},'comparison':compare(states,extra,10000),'metadata':meta}
 (p/'one-replay.json').write_text(json.dumps(report,indent=2)+'\n');print(json.dumps({k:{'observed_rows':v['observed_rows'],'match':{n:r['common_suffix'] for n,r in v['comparison'].items()}} for k,v in report['results'].items()},ensure_ascii=False)[:2000])
finally:x.terminate();x.wait()
