from pathlib import Path
import subprocess,os
p=Path(__file__).parent
for name in ['base','copyfill']:
 e=p/name/'jterm_engine';d=p/(name+'-ordinary-target');env=os.environ.copy();env['RUSTFLAGS']='';env['CARGO_TARGET_DIR']=str(d)
 subprocess.run(['cargo','build','--release','--locked','--lib','--manifest-path',str(e/'Cargo.toml')],env=env,check=True)
 deps=d/'release/deps';lib=next(deps.glob('libjterm_engine-*.rlib'));subprocess.run(['rustc','--edition=2021','-C','opt-level=3',str(p/'adapter.rs'),'--extern','jterm_engine='+str(lib),'-L','dependency='+str(deps),'-o',str(p/(name+'-ordinary'))],check=True)
s=(p/'vim-pairs.py').read_text().replace("p/'base-native'","p/'base-ordinary'").replace("p/'copyfill-native'","p/'copyfill-ordinary'");(p/'vim-ordinary.py').write_text(s)
