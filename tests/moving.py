"""Run by moving.sh. How long until a session that only shows output is up to date again?"""
import fcntl, os, pty, re, select, shutil, struct, subprocess, sys, tempfile, termios, time
import pyte

BIN = os.path.dirname(os.path.dirname(os.path.abspath(__file__))) + "/target/release/"
tmp = tempfile.mkdtemp(prefix="yon-moving.")
enter = ["nsenter", "-t", os.environ["CLIENT"], "-n"]
env = {k: v for k, v in os.environ.items() if k not in ("SSH_AUTH_SOCK", "XDG_STATE_HOME", "XDG_CONFIG_HOME")}
env.update(HOME=tmp, XDG_RUNTIME_DIR=tmp, TERM="xterm-256color", PATH=tmp + "/bin:" + env["PATH"])
os.mkdir(tmp + "/bin")
with open(tmp + "/bin/ssh", "w") as f:  # the real one may not read its settings in here
    f.write("#!/bin/sh\necho hostname 10.9.0.1; echo user root\n")
os.chmod(tmp + "/bin/ssh", 0o755)
subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", tmp + "/k"], check=True)
os.mkdir(tmp + "/.ssh", 0o700)
shutil.copy(tmp + "/k.pub", tmp + "/.ssh/authorized_keys")


def serve():
    process = subprocess.Popen([BIN + "yond", "--user", "--listen", "10.9.0.1"], env=env, stderr=subprocess.DEVNULL)
    time.sleep(0.4)
    return process


def client(sh):
    subprocess.run([*enter, "sh", "-c", sh], check=True)


server = serve()
command = [*enter, BIN + "yon", "-p", "4440", "-i", tmp + "/k"]
pid, fd = pty.fork()
if pid == 0:
    time.sleep(0.1)
    os.execvpe(command[0], [*command, "x"], env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 100, 0, 0))
screen = pyte.Screen(100, 24)
stream = pyte.ByteStream(screen)


def pump(seconds, done=lambda: False):
    end = time.monotonic() + seconds
    while time.monotonic() < end and not done():
        if select.select([fd], [], [], 0.005)[0]:
            data = os.read(fd, 65536)
            if b"\x1b[6n" in data:
                os.write(fd, b"\x1b[%d;1R" % (screen.cursor.y + 1))
            stream.feed(data)


def lag():
    times = [line.strip() for line in screen.display if re.match(r"^\d{10}\.\d+$", line.strip())]
    return time.time() - float(times[-1]) if times else 99


def back(name, seconds=10):
    start, since, worst = time.monotonic(), None, 0
    pump(0.5)
    while time.monotonic() - start < seconds:
        pump(0.05)
        worst = max(worst, lag())
        since = None if lag() > 0.6 else since or time.monotonic() - start
    print(f"{name:45} up to date after {since or 99:5.2f} s, oldest screen {worst:5.2f} s", flush=True)


pump(5, lambda: any("(yes/no)" in line for line in screen.display))
os.write(fd, b"yes\r")
pump(2.5)
os.write(fd, b"while :; do date +%s.%N; sleep 0.2; done\r")
pump(2)
client("ip route replace 10.9.0.1 via 10.2.0.1; ip link set c1 down")
back("from one network to the other")
client("ip link set c1 up; sleep .1; ip route replace 10.9.0.1 via 10.1.0.1")
back("and back, with both up")
client("ip link set c1 down; ip link set c2 down; sleep 3; ip link set c2 up; ip route replace 10.9.0.1 via 10.2.0.1")
back("nothing for 3 s, then the other network")
server.terminate(); server.wait(); server = serve()
back("server restarted")
server.kill(); server.wait(); server = serve()
back("server crashed and started again", 30)
os.write(fd, b"\x03"); pump(1); os.write(fd, b"exit\r"); os.waitpid(pid, 0)

client("ip link set c1 up; ip route replace 10.9.0.1 via 10.1.0.1")
with open(tmp + "/out", "w") as out:
    job = subprocess.Popen([*command, "x", "for i in $(seq 200000); do echo $i; done; cat"], env=env, stdin=subprocess.PIPE, stdout=out)
    time.sleep(1)
    client("ip route replace 10.9.0.1 via 10.2.0.1; ip link set c1 down")
    time.sleep(1)
    server.terminate(); server.wait(); server = serve()
    job.stdin.write(b"input\n"); job.stdin.close()
    status = job.wait(60)
same = open(tmp + "/out").read() == "".join(f"{i}\n" for i in range(1, 200001)) + "input\n"
print(f"{'a command through a move and a restart':45} status {status}, output {'complete' if same else 'WRONG'}")
# Stall the local reader long enough to fill the output queue. Both streams
# must drain before the client returns the remote exit status.
slow = subprocess.Popen([*command, "x", "head -c 9000000 /dev/zero; echo complete >&2; exit 7"],
                        env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
time.sleep(2)
out, err = slow.communicate(timeout=60)
server.terminate(); server.wait()
shutil.rmtree(tmp)
if status != 0 or not same:
    sys.exit("command output changed across reconnect")
if slow.returncode != 7 or out != bytes(9000000) or not err.endswith(b"complete\n"):
    sys.exit(f"slow reader: status {slow.returncode}, {len(out)} bytes, stderr {err[-150:]!r}")
print("slow reader: both streams complete, exit status 7")
