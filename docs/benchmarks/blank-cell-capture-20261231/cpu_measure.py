import csv,subprocess,pathlib,sys
old,new=sys.argv[1:3];captures=sorted(str(p) for p in pathlib.Path(sys.argv[3]).glob('*.bin'))
mode=sys.argv[5] if len(sys.argv)>5 else 'AB'
def run(exe,cpu,chunk,rows,cols):
 r=subprocess.run(['taskset','-c',str(cpu),exe,'--receiver','time',str(chunk),str(rows),str(cols),*captures],check=True,capture_output=True,text=True)
 lines=list(csv.reader(r.stdout.splitlines()))
 return [(l[0],l[1],l[6],l[7]) for l in lines],sum(int(l[8]) for l in lines)
with open(sys.argv[4],'w') as f:
 w=csv.writer(f);w.writerow(['mode','cpu','rows','cols','chunk','pair','order','packets','old_capture_cpu_ns','new_capture_cpu_ns'])
 for cpu in (2,6):
  for rows,cols in [(40,120),(128,256)]:
   for chunk in (64,4096):
    for i in range(9):
     order=(old,new) if i%2==0 else (new,old)
     res={k:run(old if mode=='AA' else k,cpu,chunk,rows,cols) for k in order}
     a,b=res[old],res[new]
     assert a[0]==b[0]
     w.writerow([mode,cpu,rows,cols,chunk,i,'AB' if i%2==0 else 'BA',len(a[0]),a[1],b[1]]);f.flush()
