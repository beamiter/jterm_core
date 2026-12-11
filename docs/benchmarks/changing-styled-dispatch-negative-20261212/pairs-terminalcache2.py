import runpy,sys,subprocess,statistics,json,math,hashlib
from pathlib import Path
p=Path(__file__).parent;root=Path('/home/ubuntu/projects/jterm_core');parse=runpy.run_path(str(root/'scripts/terminal-performance/libvte-unicode-compare.py'))['parse'];streams=runpy.run_path(str(p/'runner.py'))['workloads'](True,True,True,True,True)
bins={'base':p/'base-native','candidate':p/'terminalcache2-native'};results={}
for name in ['sustained-history-changing-utf8','sustained-history-changing-styled-utf8','mixed-emoji-history','sustained-history-repeated-styled-utf8','sustained-history-repeated-utf8','retained-cjk','ascii-redraw']:
 raw,_,history=streams[name];payload=p/(name+'.bin');payload.write_bytes(raw);repeats=math.ceil(16*2**20/len(raw));limit=1024 if history else 0;times={k:[] for k in bins};state=None
 for trial in range(12):
  for k in (list(bins) if trial%2==0 else list(reversed(bins))):
   meta,projection,extra=parse(subprocess.check_output([bins[k],payload,str(repeats),str(limit)],text=True));assert meta['history_rows']==history,(name,meta['history_rows'],history)
   if state is None:state=(projection,extra)
   assert state==(projection,extra),(name,k,trial)
   times[k].append(meta['cpu_ns'])
 results[name]={'payload_sha256':hashlib.sha256(raw).hexdigest(),'measured_bytes':len(raw)*repeats,'trials':12,'timings_cpu_ns':times,'median_paired_throughput_ratio':statistics.median(x/y for x,y in zip(times['base'],times['candidate'])),'styled_projection_equal':True}
 print(name,results[name]['median_paired_throughput_ratio'],flush=True);(p/('terminalcache2-'+sys.argv[1]+'.json')).write_text(json.dumps(results,indent=2)+'\n')
