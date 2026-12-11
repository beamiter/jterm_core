from pathlib import Path
from PIL import Image
import hashlib,json
p=Path('/tmp/jterm-named-history');report={}
for mode in ['move','delete','retransmit']:
 suffix='-'+mode if mode!='move'else'';backends=['history-native'+suffix,'history-fixed'+suffix];data={}
 for backend in backends:
  folder=p/backend;replies=json.loads((folder/'replies.json').read_text());assert all(not r['unexpected_key_input_hex']for r in replies)
  im=Image.open(folder/'history-before.png').convert('RGB');pts=[(i%im.width,i//im.width)for i,c in enumerate(im.getdata())if c==(0,255,0)];origin=(min(x for x,y in pts),min(y for x,y in pts));x,y=origin
  text=Image.open(folder/'text-baseline.png').convert('RGB').crop((x,y,x+64,y+64));restored=Image.open(folder/'history-after.png').convert('RGB').crop((x,y,x+64,y+64));text_diffs=[(a,b)for a,b in zip(text.getdata(),restored.getdata())if a!=b]; max_text_delta=max((abs(x-y)for a,b in text_diffs for x,y in zip(a,b)),default=0)
  stages={}
  for stage in ['history-before','live-after','history-after','gone-live','history-after-clear']:
   im=Image.open(folder/(stage+'.png')).convert('RGB');pts={(i%im.width,i//im.width)for i,c in enumerate(im.getdata())if c in[(0,255,0),(0,0,255)]};parts=[]
   while pts:
    todo=[pts.pop()];component=[]
    while todo:
     a,b=todo.pop();component.append((a,b))
     for q in[(a-1,b),(a+1,b),(a,b-1),(a,b+1)]:
      if q in pts:pts.remove(q);todo.append(q)
    bounds=(min(a for a,b in component),min(b for a,b in component),max(a for a,b in component)+1,max(b for a,b in component)+1);patch=im.crop(bounds);assert patch.size==(64,64),(mode,backend,stage,patch.size);parts.append({'relative_origin':[bounds[0]-x,bounds[1]-y],'extent':[64,64],'rgb_sha256':hashlib.sha256(patch.tobytes()).hexdigest()})
   stages[stage]=sorted(parts,key=lambda z:z['relative_origin'])
  data[backend]={'replies':[r['graphics_hex']for r in replies],'stages':stages,'text_rgb_different_pixels':len(text_diffs),'max_text_channel_delta':max_text_delta,'underlying_text_rgb_sha256':hashlib.sha256(text.tobytes()).hexdigest()}
 assert data[backends[0]]['replies']==data[backends[1]]['replies'];assert data[backends[0]]['stages']==data[backends[1]]['stages'];report[mode]=data
(p/'history-comparison.json').write_text(json.dumps(report,indent=2)+'\n');print({'native_fixed_modes_exact':list(report),'text_statistics_recorded':True,'unexpected_key_bytes':False})
