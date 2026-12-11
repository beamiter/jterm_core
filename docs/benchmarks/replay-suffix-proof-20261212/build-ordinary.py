import subprocess
from pathlib import Path
p=Path(__file__).parent
for name in ['base','extent']:
 manifest=p/name/'jterm_engine/Cargo.toml';target=p/(name+'-ordinary-target')
 env=__import__('os').environ.copy();env['RUSTFLAGS']='';env['CARGO_TARGET_DIR']=str(target)
 subprocess.run(['cargo','build','--release','--locked','--lib','--manifest-path',str(manifest)],env=env,check=True)
 d=target/'release/deps';r=next(d.glob('libjterm_engine-*.rlib'))
 subprocess.run(['rustc','--edition=2021','-C','opt-level=3',str(p/'adapter.rs'),'--extern','jterm_engine='+str(r),'-L','dependency='+str(d),'-o',str(p/(name+'-ordinary'))],check=True)
s=(p/'repeat-long.py').read_text().replace("p/'base-native'","p/'base-ordinary'").replace("p/'extent-native'","p/'extent-ordinary'")
(p/'repeat-ordinary.py').write_text(s)
