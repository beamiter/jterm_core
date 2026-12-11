from pathlib import Path
import subprocess,os
p=Path(__file__).parent
for name in ['mask-base','mask-copyfill']:
 e=p/name/'jterm_engine';env=os.environ.copy();env['RUSTFLAGS']='-C target-cpu=native'
 subprocess.run(['cargo','build','--release','--locked','--lib','--manifest-path',str(e/'Cargo.toml')],env=env,check=True)
 d=e/'target/release/deps';lib=next(d.glob('libjterm_engine-*.rlib'));subprocess.run(['rustc','--edition=2021','-C','opt-level=3','-C','target-cpu=native',str(p/'adapter.rs'),'--extern','jterm_engine='+str(lib),'-L','dependency='+str(d),'-o',str(p/(name+'-native'))],check=True)
for source,target in [('repeat-controls.py','mask-controls.py'),('vim-pairs.py','vim-mask.py'),('pairs.py','pairs-mask.py')]:
 s=(p/source).read_text().replace("p/'base-native'","p/'mask-base-native'").replace("p/'copyfill-native'","p/'mask-copyfill-native'").replace("'copyfill-long-'","'mask-long-'").replace("'copyfill-'","'mask-'")
 (p/target).write_text(s)
