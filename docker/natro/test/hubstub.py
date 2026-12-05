"""Hub stand-in: start the bridge with real pipes, send commands at given seconds, log every line.

Usage: python3 -I hubstub.py 25:start 60:stop 85:start 110:pause   (log in /tmp/natro-out.log)
"""
import subprocess, sys, threading, time
p = subprocess.Popen(["/home/user/src/wine-build/wine", r"C:\beehive\beehive-natro.exe", r"Z:\home\user\spike\natro"],
                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
log = open("/tmp/natro-out.log", "w")
def say(s): log.write(f"{time.strftime('%T')} {s}\n"); log.flush()
threading.Thread(target=lambda: [say(l.decode().rstrip()) for l in p.stdout], daemon=True).start()
t0 = time.time()
for item in sys.argv[1:]:
    at, cmd = item.split(":")
    time.sleep(max(0, t0 + float(at) - time.time()))
    p.stdin.write(cmd.encode() + b"\n"); p.stdin.flush(); say(">" + cmd)
p.wait(); say("bridge exited")
