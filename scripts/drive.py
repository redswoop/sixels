#!/usr/bin/env python3
"""Runs inside a real terminal: proxies it to a child on a pty, injecting scripted keys and taking grim shots.
usage: drive.py SCRIPT.json OUTDIR -- cmd...     script: [[seconds, "text"] | [seconds, {"shot": "name"}], ...]"""
import sys, os, pty, json, time, select, tty, termios, fcntl, subprocess, signal
def winch(*_): fcntl.ioctl(fd, termios.TIOCSWINSZ, fcntl.ioctl(0, termios.TIOCGWINSZ, b"\0" * 8))
script = json.load(open(sys.argv[1])); out = sys.argv[2]; cmd = sys.argv[sys.argv.index("--") + 1:]
time.sleep(0.5)
size = fcntl.ioctl(0, termios.TIOCGWINSZ, b"\0" * 8)
pid, fd = pty.fork()
if pid == 0:
    time.sleep(0.1); os.execvp(cmd[0], cmd)
fcntl.ioctl(fd, termios.TIOCSWINSZ, size)
signal.signal(signal.SIGWINCH, winch)
old = termios.tcgetattr(0); tty.setraw(0)
log = open(out + "/bytes.log", "w"); total = 0; due = time.time()
sent = None; lat = []
try:
    while True:
        now = time.time()
        if script and now >= due + script[0][0]:
            due = now; a = script.pop(0)[1]
            if isinstance(a, str): os.write(fd, a.encode()); sent = now
            elif "sh" in a: subprocess.run(a["sh"], shell=True, stdout=2)
            else: subprocess.run(["grim", f"{out}/{a['shot']}.png"]); due = time.time()
            log.write(f"{total} {a!r}\n"); log.flush()
        r, _, _ = select.select([0, fd], [], [], 0.01)
        if 0 in r: os.write(fd, os.read(0, 65536))
        if fd in r:
            b = os.read(fd, 1 << 20)
            if not b: break
            total += len(b)
            if sent: log.write(f"  first output after {1000*(time.time()-sent):.1f} ms\n"); sent = None
            while b: b = b[os.write(1, b):]
except OSError: pass
finally:
    termios.tcsetattr(0, termios.TCSANOW, old)
    _, st = os.waitpid(pid, 0); log.write(f"exit {st} total {total}\n"); log.close()
    open(out + "/done", "w").close()
