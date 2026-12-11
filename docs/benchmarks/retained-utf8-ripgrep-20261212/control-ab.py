import hashlib,json,math,runpy,statistics,subprocess,sys
from pathlib import Path
binaries={name:Path(value) for name,value in [('base',sys.argv[2]),('candidate',sys.argv[3])]}
payload=Path(sys.argv[1])
raw=payload.read_bytes()
mib=int(sys.argv[4])
trials=int(sys.argv[5])
repeats=math.ceil(mib*2**20/len(raw))
parse=runpy.run_path('scripts/terminal-performance/libvte-unicode-compare.py')['parse']
out=Path(sys.argv[6])
report={'scope':'Paired exact Git graph and changing-diff payload on two native engine builds.',
        'payload_sha256':hashlib.sha256(raw).hexdigest(),'measured_bytes':len(raw)*repeats,'trials':trials,'cpu_affinity':sorted(__import__('os').sched_getaffinity(0)),
        'binary_sha256':{k:hashlib.sha256(v.read_bytes()).hexdigest() for k,v in binaries.items()},'results':{}}
for saved in (0, 1024):
    times={k:[] for k in binaries}
    cpu_times={k:[] for k in binaries}
    projection=None
    for trial in range(trials):
        names=list(binaries) if trial%2==0 else list(reversed(binaries))
        for name in names:
            cmd=[binaries[name],payload,str(repeats),str(saved)]
            meta,state,extra=parse(subprocess.check_output(cmd,text=True))
            assert state['history_rows']==saved,(name,state['history_rows'])
            if projection is None:
                projection=(state,extra)
            assert projection==(state,extra),(name,saved,trial)
            times[name].append(meta['elapsed_ns'])
            assert meta['cpu_ns'] is not None
            cpu_times[name].append(meta['cpu_ns'])
    ratios=[x/y for x,y in zip(times['base'],times['candidate'])]
    report['results'][str(saved)]={'median_paired_throughput_ratio':statistics.median(ratios),
      'mib_per_second':{k:len(raw)*repeats/2**20*1e9/statistics.median(v) for k,v in times.items()},
      'timings_ns':times,'process_cpu_ns':cpu_times,
      'median_paired_cpu_throughput_ratio':statistics.median(x/y for x,y in zip(cpu_times['base'],cpu_times['candidate'])),
      'cpu_mib_per_second':{k:len(raw)*repeats/2**20*1e9/statistics.median(v) for k,v in cpu_times.items()},
      'styled_projection_equal': True}
    print(saved,report['results'][str(saved)]['median_paired_throughput_ratio'],report['results'][str(saved)]['mib_per_second'])
out.write_text(json.dumps(report,indent=2)+'\n')
