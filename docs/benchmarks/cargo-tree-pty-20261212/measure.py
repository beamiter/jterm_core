from pathlib import Path
import runpy,subprocess,json,os,time,gzip,hashlib,math,statistics
p=Path(__file__).parent;root=Path('/home/ubuntu/projects/jterm_core');projection=runpy.run_path(str(root/'scripts/terminal-performance/libvte-unicode-compare.py'));compare=runpy.run_path(str(root/'scripts/terminal-performance/styled-app-compare.py'))['compare'];base=Path(Path('/tmp/jterm-ascii-proof-path').read_text().strip())
bins={'jterm':base/'git-final-ordinary','ghostty':Path('/tmp/jterm-ghostty-tip-audit/ghostty-tip'),'libvte':Path('/nix/store/sz7gyy4p0gcxv20c4km8dmvnjjr8qlas-jterm-libvte-unicode-peer/bin/libvte-peer')};x=subprocess.Popen(['Xvfb',':171','-screen','0','1280x1024x24','-nolisten','tcp'],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL);raw=(p/'cargo-tree.bin').read_bytes();repeats=math.ceil(8*2**20/len(raw));samples={str(saved):{name:[] for name in bins} for saved in [0,360]};report={'scope':'Diagnostic ordinary engine vs signed tip and actual VTE widget, no trajectory calibration.','cpu':20,'repeats':repeats,'measured_bytes':len(raw)*repeats,'trials':6,'binary_sha256':{k:hashlib.sha256(v.read_bytes()).hexdigest() for k,v in bins.items()},'results':{}}
try:
 for _ in range(300):
  if Path('/tmp/.X11-unix/X171').exists():break
  time.sleep(.01)
 for trial in range(6):
  for saved in ([0,360] if trial%2==0 else [360,0]):
   states={};extra={};names=list(bins);names=names[trial%3:]+names[:trial%3]
   for name in names:
    limit=saved+40 if name=='libvte' and saved else saved;cmd=[str(bins[name]),str(p/'cargo-tree.bin'),str(repeats),str(limit)]
    if name=='ghostty':cmd+=['--grapheme-mode=on']
    env={**os.environ,'DISPLAY':':171','GDK_BACKEND':'x11','NO_AT_BRIDGE':'1'};output=subprocess.check_output(cmd,text=True,env=env);meta,states[name],extra[name]=projection['parse'](output);samples[str(saved)][name].append(meta['cpu_ns']);
    if trial==0:
     with gzip.open(p/f'bulk-{saved}-{name}.txt.gz','wt') as f:f.write(output)
   result=compare(states,extra,10000)
   assert all(v['common_suffix']['fully_equal'] for v in result.values()),result
   assert result['jterm']['common_suffix']['styled_projection_equal'],result
   report['results'][str(saved)]={'observed_rows':{k:s['history_rows'] for k,s in states.items()},'comparison':result,'timings_cpu_ns':samples[str(saved)]}
 report['results']={mode:{**d,'mib_per_cpu_second':{k:len(raw)*repeats/2**20*1e9/statistics.median(v) for k,v in d['timings_cpu_ns'].items()}} for mode,d in report['results'].items()};(p/'diagnostic-throughput.json').write_text(json.dumps(report,indent=2)+'\n');print(json.dumps({k:{'observed_rows':v['observed_rows'],'mib_per_cpu_second':v['mib_per_cpu_second']} for k,v in report['results'].items()}))
finally:x.terminate();x.wait()
