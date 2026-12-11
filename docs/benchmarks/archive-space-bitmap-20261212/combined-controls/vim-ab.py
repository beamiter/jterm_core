from pathlib import Path
import subprocess,json,statistics,math,hashlib,runpy,sys
p=Path(sys.argv[4]);p.mkdir(parents=True,exist_ok=True);capture=Path(sys.argv[5]);root=Path('/home/ubuntu/projects/jterm_core');parse=runpy.run_path(str(root/'scripts/terminal-performance/libvte-unicode-compare.py'))['parse'];raw=(capture/'output.bin').read_bytes();bins={'base':Path(sys.argv[2]),'candidate':Path(sys.argv[3])}
report={'cpu':sys.argv[1],'binary_sha256':{k:hashlib.sha256(v.read_bytes()).hexdigest() for k,v in bins.items()},'payload_sha256':hashlib.sha256(raw).hexdigest(),'bytes':len(raw)*math.ceil(16*2**20/len(raw)),'trials':16,'results':{}}
for limit in [0,360]:
 times={k:[] for k in bins};state=None;repeats=math.ceil(16*2**20/len(raw))
 for trial in range(16):
  for name in (list(bins) if trial%2==0 else list(reversed(bins))):
   meta,projection,extra=parse(subprocess.check_output([bins[name],capture/'output.bin',str(repeats),str(limit)],text=True))
   if state is None:state=(projection,extra)
   assert state==(projection,extra),(name,trial,limit)
   times[name].append(meta['cpu_ns'])
 report['results'][str(limit)]={'ratio':statistics.median(a/b for a,b in zip(times['base'],times['candidate'])),'cpu_ns':times,'full_styled_state_equal':True,'actual_saved_rows':state[0]['history_rows']}
 print(limit,report['results'][str(limit)]['ratio'],flush=True);(p/('vim-'+sys.argv[1]+'.json')).write_text(json.dumps(report,indent=2)+'\n')
points=[]
for f in sorted(capture.glob('checkpoint-*.json')):
 point=json.loads(f.read_text());payload=p/'checkpoint.bin';payload.write_bytes(raw[:point['offset']]);state=None
 for name,exe in bins.items():
  meta,projection,extra=parse(subprocess.check_output([exe,payload,'1','360'],text=True))
  if state is None:state=(projection,extra)
  assert state==(projection,extra),(name,point)
 points.append({'checkpoint':point,'full_styled_state_equal':True})
report['checkpoints']=points;(p/('vim-'+sys.argv[1]+'.json')).write_text(json.dumps(report,indent=2)+'\n')
