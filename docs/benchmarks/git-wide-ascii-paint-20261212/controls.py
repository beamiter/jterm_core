import runpy,sys,subprocess,statistics,json,math,hashlib
from pathlib import Path
p=Path(sys.argv[1]);root=Path.cwd()
parse=runpy.run_path(str(root/'scripts/terminal-performance/libvte-unicode-compare.py'))['parse']
streams=runpy.run_path(str(Path(__file__).with_name('workloads.py')))['workloads'](True,True,True,True,True)
bins={'base':Path(sys.argv[2]),'candidate':Path(sys.argv[3])}
results={}
for name in ['retained-unicode','retained-cjk','mixed-emoji-history','retained-styled-spans','fixed-shape-entropy','cluster-entropy-history']:
 raw,_,history=streams[name];payload=p/(name+'.bin');payload.write_bytes(raw);repeats=math.ceil(8*2**20/len(raw));times={k:[] for k in bins};state=None
 for trial in range(9):
  for k in (list(bins) if trial%2==0 else list(reversed(bins))):
   meta,projection,extra=parse(subprocess.check_output([bins[k],payload,str(repeats),'1024'],text=True));assert meta['history_rows']==history,(name,meta['history_rows'],history)
   if state is None:state=(projection,extra)
   assert state==(projection,extra),(name,k,trial)
   times[k].append(meta['cpu_ns'])
 results[name]={'payload_sha256':hashlib.sha256(raw).hexdigest(),'measured_bytes':len(raw)*repeats,'trials':9,'timings_cpu_ns':times,'median_paired_throughput_ratio':statistics.median(x/y for x,y in zip(times['base'],times['candidate'])),'styled_projection_equal':True}
 print(name,results[name]['median_paired_throughput_ratio'],flush=True)
 (p/'fused-guarded-controls.json').write_text(json.dumps(results,indent=2)+'\n')
