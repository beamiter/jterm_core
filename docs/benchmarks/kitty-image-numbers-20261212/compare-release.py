from pathlib import Path
from PIL import Image
import json,hashlib
p=Path('/tmp/jterm-image-number')
inputs={'native':p/'sizing-native-pixels','prior_hosted':p/'after-gtk-pixels','release_hosted':p/'release-gtk-pixels'}
replies={k:json.loads((v/'replies.json').read_text())for k,v in inputs.items()}
assert len(replies['native'])==len(replies['prior_hosted'])==len(replies['release_hosted'])==12
records=[]
for index,native in enumerate(replies['native']):
 name=native['name'];row={'stage':name,'graphics_envelopes_equal':all(replies[k][index]['name']==name and replies[k][index]['graphics_hex']==native['graphics_hex']for k in inputs),'patches':{}}
 assert row['graphics_envelopes_equal'],name
 for key,folder in inputs.items():
  im=Image.open(folder/(name+'.png')).convert('RGB')
  points=[(i%im.width,i//im.width)for i,color in enumerate(im.getdata())if color in[(255,0,0),(0,255,0),(0,0,255),(255,255,0)]]
  bounds=(min(x for x,y in points),min(y for x,y in points),max(x for x,y in points)+1,max(y for x,y in points)+1)if points else None
  patch=im.crop(bounds)if bounds else None
  row['patches'][key]={'bounds':bounds,'extent':patch.size if patch else None,'rgb_sha256':hashlib.sha256(patch.tobytes()).hexdigest()if patch else None}
 hashes={v['rgb_sha256']for v in row['patches'].values()};assert len(hashes)==1,(name,row)
 if hashes!={None}:assert all(v['extent']==(64,64)for v in row['patches'].values())
 records.append(row)
report={'graphics_stages':12,'painted_stages':sum(r['patches']['native']['rgb_sha256']is not None for r in records),'comparison':'Every native/prior-Hosted/final-Hosted graphics envelope equal; every aligned painted patch RGB byte equal. Nonpainted controls have no source colors; this does not infer zero-area crop rendering behavior.','records':records}
(p/'release-comparison.json').write_text(json.dumps(report,indent=2)+'\n')
print({'graphics_stages_equal':12,'painted_patches_equal':report['painted_stages']})
