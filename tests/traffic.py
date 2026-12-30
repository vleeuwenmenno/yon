"""Run by traffic.sh."""
import fcntl, os, pty, select, shutil, struct, subprocess, tempfile, termios, time
import pyte

BIN = os.path.dirname(os.path.dirname(os.path.abspath(__file__))) + "/target/release/"
W, H = 140, 45
tmp = tempfile.mkdtemp(prefix="yon-traffic.")
env = {k: v for k, v in os.environ.items() if k not in ("SSH_AUTH_SOCK", "XDG_STATE_HOME", "XDG_CONFIG_HOME")}
env.update(HOME=tmp, XDG_RUNTIME_DIR=tmp, TERM="xterm-256color", PATH=tmp + "/bin:" + env["PATH"])
os.mkdir(tmp + "/bin")


def script(name, text):
    with open(f"{tmp}/bin/{name}", "w") as f:
        f.write(text)
    os.chmod(f"{tmp}/bin/{name}", 0o755)


script("ssh", "#!/bin/sh\necho hostname 127.0.0.1; echo user root\n")
script("progress", """#!/usr/bin/python3
import time
for i in range(250):
    print(f"\\rReading package lists... {i * 100 // 250}% [{'|/-' [i % 3]}]", end="", flush=True)
    time.sleep(.04)
print()
""")
script("rain", f"""#!/usr/bin/python3
import random, sys, time
random.seed(1)
heads = [random.randrange({H}) for _ in range({W // 2})]
print("\\x1b[?1049h\\x1b[2J", end="")
for _ in range(250):
    out = []
    for i, y in enumerate(heads):
        out.append(f"\\x1b[{{y + 1}};{{i * 2 + 1}}H\\x1b[32m{{chr(random.randrange(33, 126))}}\\x1b[{{(y - 12) % {H} + 1}};{{i * 2 + 1}}H ")
        heads[i] = (y + 1) % {H}
    sys.stdout.write("".join(out)); sys.stdout.flush()
    time.sleep(.04)
print("\\x1b[?1049l", end="")
""")
subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", tmp + "/k"], check=True)
os.mkdir(tmp + "/.ssh", 0o700)
shutil.copy(tmp + "/k.pub", tmp + "/.ssh/authorized_keys")
server = subprocess.Popen([BIN + "yond", "--user", "--listen", "127.0.0.1"], env=env, stderr=subprocess.DEVNULL)
time.sleep(0.4)


def counted():
    line = next(l for l in open("/proc/net/dev") if "lo:" in l).split(":")[1].split()
    return int(line[8]) - 14 * int(line[9]), int(line[9])


pid, fd = pty.fork()
if pid == 0:
    time.sleep(0.1)
    os.execvpe(BIN + "yon", ["yon", "--stats", "-p", "4440", "-i", tmp + "/k", "x"], env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", H, W, 0, 0))
screen = pyte.Screen(W, H)
stream = pyte.ByteStream(screen)
frames = 0


def pump(seconds, done=lambda: False):
    global frames
    end = time.monotonic() + seconds
    while time.monotonic() < end and not done():
        if select.select([fd], [], [], 0.005)[0]:
            data = os.read(fd, 65536)
            frames += 1
            if b"\x1b[6n" in data:
                os.write(fd, b"\x1b[%d;1R" % (screen.cursor.y + 1))
            stream.feed(data)


def lap(name, action):
    global frames
    before, frames = counted(), 0
    action()
    size, packets = (a - b for a, b in zip(counted(), before))
    print(f"{name:32}{size / 1000:8.1f} KB  {packets:5} packets  {frames:5} times drawn", flush=True)


def type_text(text, pace=0.13):
    for letter in text:
        os.write(fd, letter.encode())
        pump(pace)


def connect():
    pump(8, lambda: any("(yes/no)" in line for line in screen.display))
    os.write(fd, b"yes\r")
    pump(3)


def run(name, seconds):
    os.write(fd, name.encode() + b"\r")
    pump(seconds)


lap("connect", connect)
os.write(fd, b"PS1='$ '; unset PROMPT_COMMAND; clear\r")
pump(2)
lap("40 letters typed", lambda: (type_text("echo the quick brown fox jumps over it a"), pump(1)))
lap("Enter, and its output", lambda: run("", 2))
os.write(fd, f"PATH=$PATH:{tmp}/bin\r".encode())
pump(1)
lap("progress bar, 10 s, 25 a second", lambda: run("progress", 12))
lap("animation, 10 s, 25 a second", lambda: run("rain", 12))
lap("nothing, 30 s", lambda: pump(30))
os.write(fd, b"exit\r")
os.waitpid(pid, 0)
server.terminate()
server.wait()
shutil.rmtree(tmp)
