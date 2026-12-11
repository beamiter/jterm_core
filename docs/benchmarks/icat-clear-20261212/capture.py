import os,pty,select,time,pathlib,json,fcntl,termios,struct
p=pathlib.Path('/tmp/jterm-icat-clear');pid,fd=pty.fork()
if pid==0:
 fcntl.ioctl(0,termios.TIOCSWINSZ,struct.pack('HHHH',24,80,800,480))
 os.environ['TERM']='xterm-kitty';os.environ['KITTY_WINDOW_ID']='1';os.execv('/tmp/jterm-kitty-compression/bin/kitten',['kitten','icat','--clear','--transfer-mode=stream'])
out=b'';end=time.monotonic()+5
while time.monotonic()<end:
 if select.select([fd],[],[],.2)[0]:
  try:data=os.read(fd,65536)
  except OSError:break
  if not data:break
  out+=data
 done,status=os.waitpid(pid,os.WNOHANG)
 if done:break
else:os.kill(pid,15);os.waitpid(pid,0)
os.close(fd);(p/'client.bin').write_bytes(out);print(repr(out))
