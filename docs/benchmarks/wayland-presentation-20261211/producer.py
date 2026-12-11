import sys,time
sys.stdout.write('\x1b[?25l\x1b[2J')
for i in range(30):
 sys.stdout.write(f'\x1b[H\x1b[48;2;{17 if i%2 else 229};{223 if i%2 else 39};{87 if i%2 else 137}m'+(' '*40+'\r\n')*10+'\x1b[0m')
 sys.stdout.flush();time.sleep(.1)
time.sleep(.3)
