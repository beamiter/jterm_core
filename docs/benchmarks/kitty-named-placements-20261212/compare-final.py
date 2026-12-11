from pathlib import Path
from PIL import Image
import json,hashlib
p=Path('/tmp/jterm-placement-ids');backends=['verified-native-pixels','verified-gtk-pixels','final-gtk-pixels'];records={k:json.loads((p/k/'replies.json').read_text())for k in backends}
assert all(len(rows)==10 for rows in records.values())
assert all(records[k][i]['name']==records[backends[0]][i]['name']and records[k][i]['graphics_hex']==records[backends[0]][i]['graphics_hex']for k in backends for i in range(10))
out={}
for backend in backends:
 im=Image.open(p/backend/'put17.png').convert('RGB');pts=[(i%im.width,i//im.width)for i,c in enumerate(im.getdata())if c==(0,255,0)];origin=(min(x for x,y in pts),min(y for x,y in pts));x,y=origin
 before=Image.open(p/backend/'text.png').convert('RGB').crop((x,y,x+64,y+64));after=Image.open(p/backend/'delete19.png').convert('RGB').crop((x,y,x+64,y+64));assert before.tobytes()==after.tobytes();out[backend]={'underlying_text_restored_exactly':True,'underlying_text_sha256':hashlib.sha256(before.tobytes()).hexdigest(),'stages':{}}
 for stage in ['put17','put18','move17','delete17','put19','delete18']:
  im=Image.open(p/backend/(stage+'.png')).convert('RGB');pts={(i%im.width,i//im.width)for i,c in enumerate(im.getdata())if c==(0,255,0)};components=[]
  while pts:
   todo=[pts.pop()];part=[]
   while todo:
    a,b=todo.pop();part.append((a,b))
    for q in [(a-1,b),(a+1,b),(a,b-1),(a,b+1)]:
     if q in pts:pts.remove(q);todo.append(q)
   box=(min(a for a,b in part),min(b for a,b in part),max(a for a,b in part)+1,max(b for a,b in part)+1);patch=im.crop(box);assert patch.size==(64,64);components.append({'relative_origin':[box[0]-x,box[1]-y],'extent':[64,64],'rgb_sha256':hashlib.sha256(patch.tobytes()).hexdigest()})
  out[backend]['stages'][stage]=sorted(components,key=lambda z:z['relative_origin'])
assert all(out[k]['stages']==out[backends[0]]['stages']for k in backends)
report={'reply_stages_equal':10,'painted_stages_equal':6,'painted_components_per_backend':9,'text_restored_exactly_each_backend':True,'backends':out};(p/'final-comparison.json').write_text(json.dumps(report,indent=2)+'\n');print({k:v for k,v in report.items()if k!='backends'})
