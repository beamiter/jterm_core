from kittens.tui.images import ImageManager
from pathlib import Path
from collections import defaultdict,deque
import json
p=Path('/tmp/jterm-put-missing');results=[]
for name in ['hosted-before.json','hosted-final.json','native.json']:
 packet=bytes.fromhex(json.loads((p/name).read_text())[0]['graphics_hex'][0]);manager=ImageManager.__new__(ImageManager);manager.transmission_status={1001:'OK'};manager.placements_in_flight=defaultdict(deque,{1001:deque([object()])});calls=[];manager.resend_image=lambda image_id,placement:calls.append(image_id);manager.handle_response(packet[2:-2].decode('ascii'));results.append({'input':name,'resend_calls':calls})
(p/'client-recovery.json').write_text(json.dumps(results,indent=2)+'\n')
