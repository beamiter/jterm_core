from pathlib import Path
import json,runpy,subprocess,statistics,math,hashlib,sys
p=Path('/tmp/jterm-jq-width-path').read_text();p=Path(p);r=Path('/home/ubuntu/projects/jterm_core');parse=runpy.run_path(str(r/'scripts/terminal-performance/libvte-unicode-compare.py'))['parse'];raw=(p/'jq-output.bin').read_bytes();repeats=math.ceil(8*2**20/len(raw));out={'cpu':sys.argv[1],'repeats':repeats,'bytes':len(raw)*repeats,'payload_sha256':hashlib.sha256(raw).hexdigest(),'results':{}}
for width in [80,160]:
 source=(r/'scripts/terminal-performance/libvte-unicode-compare.py').read_text().replace('(120, 40)', '('+str(width)+', 40)').replace('col < 120','col < '+str(width))
 namespace={'__name__':'width_parser'};exec(compile(source,'width-parser.py','exec'),namespace);parse=namespace['parse']
 for history in [0,360]:
  state=None;times={k:[] for k in ['base','inherited']}
  for trial in range(12):
   for name in (list(times) if trial%2==0 else list(reversed(times))):
    meta,projection,extra=parse(subprocess.check_output([str(p/f'{name}-{width}'),str(p/'jq-output.bin'),str(repeats),str(history)],text=True))
    assert meta['history_rows']==history
    if state is None:state=(projection,extra)
    assert state==(projection,extra),(name,width,history,trial)
    times[name].append(meta['cpu_ns'])
  key=f'{width}/{history}';out['results'][key]={'median_paired_throughput_ratio':statistics.median(a/b for a,b in zip(times['base'],times['inherited'])),'cpu_ns':times,'full_styled_state_equal':True};print(key,out['results'][key]['median_paired_throughput_ratio'],flush=True);(p/('widths-'+sys.argv[1]+'.json')).write_text(json.dumps(out,indent=2)+'\n')
