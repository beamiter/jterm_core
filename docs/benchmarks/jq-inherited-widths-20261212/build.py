from pathlib import Path
import tempfile,tarfile,zipfile,subprocess,os,hashlib,json
p=Path(tempfile.mkdtemp(prefix='jterm-jq-width-'));Path('/tmp/jterm-jq-width-path').write_text(str(p));r=Path('/home/ubuntu/projects/jterm_core')
for name,archive in [('base',r/'docs/benchmarks/direct-history-viewport-20261212/final-engine.tar.gz'),('inherited',Path('/tmp/jterm-jq-archive-3trreerz/inherited-engine.tar.gz'))]:
 with tarfile.open(archive) as t:t.extractall(p/name)
with zipfile.ZipFile(r/'docs/benchmarks/jq-pty-comparator-20261212/application-capture.zip') as z:(p/'jq-output.bin').write_bytes(z.read('jq-output.bin'))
for width in [80,160]:
 (p/f'adapter-{width}.rs').write_text((r/'scripts/terminal-performance/styled-app-native.rs').read_text().replace('Terminal::new(40, 120)','Terminal::new(40, '+str(width)+')'))
for name in ['base','inherited']:
 e=p/name/'jterm_engine';env=os.environ.copy();env['RUSTFLAGS']=''
 subprocess.run(['cargo','build','--release','--locked','--lib','--manifest-path',str(e/'Cargo.toml')],env=env,check=True)
 d=e/'target/release/deps';lib=next(d.glob('libjterm_engine-*.rlib'))
 for width in [80,160]:
  subprocess.run(['rustc','--edition=2021','-C','opt-level=3',str(p/f'adapter-{width}.rs'),'--extern','jterm_engine='+str(lib),'-L','dependency='+str(d),'-o',str(p/f'{name}-{width}')],check=True)
print(p)
