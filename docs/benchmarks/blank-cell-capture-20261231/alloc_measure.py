import csv, subprocess, pathlib, sys
captures=sorted(str(p) for p in pathlib.Path(sys.argv[3]).glob('*.bin'))
old,new=sys.argv[1:3]
def run(exe,cpu,chunk,rows,cols):
 p=subprocess.run(['taskset','-c',str(cpu),exe,'--receiver','time',str(chunk),str(rows),str(cols),*captures],check=True,capture_output=True,text=True)
 return list(csv.reader(p.stdout.splitlines()))
with open(sys.argv[4],'w') as f:
 w=csv.writer(f);w.writerow(['cpu','rows','cols','chunk','pair','recording','packets','base_calls','candidate_calls','base_requested_bytes','candidate_requested_bytes'])
 for cpu in (2,6):
  for rows,cols in [(40,120),(128,256)]:
   for chunk in (64,4096):
    for i in range(3):
     order=(old,new) if i%2==0 else (new,old)
     res={x:run(x,cpu,chunk,rows,cols) for x in order}
     a,b=res[old],res[new]
     assert [(x[0],x[1],x[6],x[7]) for x in a]==[(x[0],x[1],x[6],x[7]) for x in b]
     for name in sorted({r[0] for r in a}):
      aa=[r for r in a if r[0]==name];bb=[r for r in b if r[0]==name]
      w.writerow([cpu,rows,cols,chunk,i,name,len(aa),sum(int(r[8]) for r in aa),sum(int(r[8]) for r in bb),sum(int(r[9]) for r in aa),sum(int(r[9]) for r in bb)])
     f.flush()
