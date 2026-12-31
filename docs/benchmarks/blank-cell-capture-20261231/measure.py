import csv, subprocess, pathlib, sys
captures=sorted(str(p) for p in pathlib.Path(sys.argv[3]).glob('*.bin'))
old,new=sys.argv[1:3]
out=pathlib.Path(sys.argv[4]);mode=sys.argv[5] if len(sys.argv)>5 else 'AB'
def measure(exe,cpu,chunk,rows,cols):
 r=subprocess.run(['taskset','-c',str(cpu),exe,'--receiver','time',str(chunk),str(rows),str(cols),*captures],check=True,capture_output=True,text=True)
 data=[line.split(',') for line in r.stdout.splitlines()]
 # cross-build same input coordinates, row patch counts and conservative charge
 witness=[(d[0],d[1],d[6],d[7]) for d in data]
 totals=[sum(int(d[i]) for d in data) for i in range(2,6)]
 return witness,totals
with out.open('w') as f:
 w=csv.writer(f);w.writerow(['mode','cpu','chunk','rows','cols','pair','order','packets','old_feed_ns','old_capture_ns','old_delta_ns','old_apply_ns','new_feed_ns','new_capture_ns','new_delta_ns','new_apply_ns'])
 for cpu in (2,6):
  for rows,cols in [(40,120),(128,256)]:
   for chunk in (64,4096):
    for i in range(9):
     order=(old,new) if i%2==0 else (new,old)
     result={k:measure(old if mode=='AA' else k,cpu,chunk,rows,cols) for k in order}
     a,b=result[old],result[new]
     assert a[0]==b[0],(cpu,chunk,rows,i)
     w.writerow([mode,cpu,chunk,rows,cols,i,'AB' if i%2==0 else 'BA',len(a[0]),*a[1],*b[1]])
     f.flush()
