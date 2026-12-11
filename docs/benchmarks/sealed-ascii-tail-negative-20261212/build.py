from pathlib import Path
import os,subprocess
p=Path(__file__).parent
for name in ['base','sealed']:
 env=os.environ.copy();env['RUSTFLAGS']='-C target-cpu=native';e=p/name/'jterm_engine'
 subprocess.run(['cargo','build','--locked','--release','--lib','--manifest-path',str(e/'Cargo.toml')],env=env,check=True)
 d=e/'target/release/deps';lib=next(d.glob('libjterm_engine-*.rlib'))
 subprocess.run(['rustc','--edition=2021','-C','opt-level=3','-C','target-cpu=native',str(p/'adapter.rs'),'--extern','jterm_engine='+str(lib),'-L','dependency='+str(d),'-o',str(p/(name+'-native'))],check=True)
s=Path('/tmp/jterm-repeat-styled-03chr0yg/pairs.py').read_text().replace("p/'extent-native'","p/'sealed-native'").replace("'extent-'+sys.argv[1]","'sealed-'+sys.argv[1]");(p/'pairs.py').write_text(s)
