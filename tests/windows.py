"""Runs yon.exe on Windows against a server in WSL: windows.py YON.EXE YOND_DIR
YOND_DIR holds yond, yond-login and yon-session for Linux. Needs pywinpty and pyte."""
import hashlib, os, re, subprocess, sys, threading, time, urllib.request
import windows_common as common

common.only_in_hosted_ci()
import pyte
from winpty import PtyProcess

yon, linux = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
failed = False
common.watch(400)


def check(name, ok, detail=""):
    global failed
    failed |= not ok
    print(f"  {'ok   ' if ok else 'WRONG'} {name}  {detail if not ok else ''}", flush=True)


def wsl(script, **options):
    return subprocess.run(["wsl", "-u", "root", "--exec", "bash", "-c", script], capture_output=True, text=True, **options)


tmp = common.temporary()
environment = common.own_settings(tmp, "APPDATA", "LOCALAPPDATA")
key = os.path.join(tmp, "k")
subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "test key", "-f", key], check=True)
public = open(key + ".pub").read().strip()
files = "/mnt/" + linux[0].lower() + linux[2:].replace("\\", "/")
there = wsl("mktemp -d /tmp/yon-test.XXXXXX", check=True).stdout.strip()  # nothing of root's own is touched


def remove_there():
    # The web server by its number, and what runs one of our programs.
    wsl(f"kill $(cat {there}/web.pid); for p in /proc/[0-9]*; do case $(readlink $p/exe) in {there}/*) kill ${{p#/proc/}};; esac; done; rm -rf {there}", timeout=60)


common.later(remove_there)
print(wsl(f"mkdir -p -m700 {there}/home/.ssh {there}/run {there}/web && cp '{files}'/* {there} && chmod 755 {there}/yond* {there}/yon-session && echo '{public}' > {there}/home/.ssh/authorized_keys && chmod 600 {there}/home/.ssh/authorized_keys && head -c 5000000 /dev/urandom > {there}/web/big; uname -r", check=True).stdout)
ip = wsl("hostname -I").stdout.split()[0]
START = f"cd {there}/home; echo $$ > {there}/yond.pid; HOME={there}/home XDG_STATE_HOME={there}/state USER=root SHELL=/bin/bash XDG_RUNTIME_DIR={there}/run exec {there}/yond --user --listen {ip}:4440"


def stop_server():
    wsl(f"kill $(cat {there}/yond.pid)")


def serve():
    process = subprocess.Popen(["wsl", "-u", "root", "--exec", "bash", "-c", START], stderr=subprocess.PIPE, text=True)
    print(process.stderr.readline().strip(), flush=True)
    threading.Thread(target=lambda: [print("server:", line.strip()) for line in process.stderr], daemon=True).start()
    return process


serve()
web = subprocess.Popen(["wsl", "-u", "root", "--exec", "bash", "-c", f"echo $$ > {there}/web.pid; exec python3 -m http.server 4559 --bind 127.0.0.1 --directory {there}/web"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
common.later(lambda: common.end(common.processes(f"$_.ExecutablePath -eq '{os.path.realpath(yon)}'")))
settings = os.path.join(environment["APPDATA"], "yon")
options = ["-p", "4440", "-i", key, "-l", "root"]


def run(*arguments, **more):
    return subprocess.run([yon, *arguments], capture_output=True, timeout=60, env=environment, **more)


class Window:
    """A console that someone looks at."""

    def __init__(self, *arguments, cols=100, rows=30):
        self.screen = pyte.Screen(cols, rows)
        self.stream = pyte.Stream(self.screen)
        self.process = PtyProcess.spawn([yon, *arguments], dimensions=(rows, cols), env=environment)
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        try:
            while True:
                self.stream.feed(self.process.read(65536))
        except EOFError:
            pass

    def text(self):
        return "\n".join(line.rstrip() for line in self.screen.display).strip()

    def wait(self, pattern, seconds=20):
        end = time.time() + seconds
        while time.time() < end:
            if re.search(pattern, self.text(), re.M):
                return True
            time.sleep(0.05)
        return False

    def type(self, text):
        self.process.write(text)

    def ended(self, seconds=10):
        end = time.time() + seconds
        while self.process.isalive() and time.time() < end:
            time.sleep(0.05)
        return self.process.exitstatus if not self.process.isalive() else None


# The first time, in a console: the question about the server.
first = Window(*options, ip)
check("asks about a new server", first.wait(r"\(yes/no\)"), first.text())
first.type("yes\r")
check("a prompt", first.wait(r"[#$] *$"), first.text())
check("remembers the server", os.path.exists(os.path.join(settings, "known_hosts")))
first.type("echo typed-$((6*7)) é│😀\r")
check("typing, and characters beyond ASCII", first.wait(r"^typed-42 é│"), first.text())
first.type("cat -v\r")
time.sleep(1)
first.type("\x1b[A\x1a")
check("arrows and Ctrl-Z arrive", first.wait(r"\^\[\[A\^Z|Stopped"), first.text())
first.type("\x03")
time.sleep(0.5)
first.type("sleep 100\r")
time.sleep(1)
first.type("\x03")
time.sleep(0.5)
first.type("\recho after-$?; stty size\r")
check("Ctrl-C stops a program there, not yon", first.wait(r"^after-"), first.text())
check("the size of the window", first.wait(r"^30 100"), first.text())
first.process.setwinsize(25, 80)
first.screen.resize(25, 80)
time.sleep(1.5)
first.type("clear; stty size\r")
check("and a new size", first.wait(r"^25 80"), first.text())

view = Window("stat", cols=120, rows=40)
check("yon stat shows the session", view.wait(r"PID [0-9]+.*connected") and view.wait("keys shown"), view.text())
print(view.text())
view.type("q")
check("and q leaves", view.ended() == 0)
first.type("exit 5\r")
time.sleep(0.5)
first.type("exit 5\r")  # the first time, it says that a job is stopped
check("the status of the shell", first.ended() == 5, str(first.process.exitstatus))

done = run(*options, "-n", ip, "echo hello; echo oops >&2; exit 7")
check("a command, its output and status", (done.stdout, done.stderr, done.returncode) == (b"hello\n", b"oops\n", 7), str(done))
data = os.urandom(3_000_000)
check("binary data, both ways", run(*options, ip, "cat", input=data).stdout == data)
check("the key and its name", b"test key" in run("--keys", "-i", key).stdout, str(run("--keys", "-i", key)))

tunnel = subprocess.Popen([yon, *options, "-N", "-L", "4560:localhost:4559", ip], stderr=subprocess.DEVNULL, env=environment)
time.sleep(3)
sums = [hashlib.md5(urllib.request.urlopen("http://127.0.0.1:4560/big", timeout=30).read()).hexdigest(), wsl(f"md5sum {there}/web/big").stdout.split()[0]]
check("a tunnel", sums[0] == sums[1], str(sums))
time.sleep(1.2)
numbers = run("stat", "-v").stdout.decode()
check("and its numbers", "port 4560: 0 open now, 1 so far" in numbers and "localhost:4559" not in numbers, numbers)
tunnel.kill()

job = subprocess.Popen([yon, *options, "-n", ip, "for i in $(seq 50); do echo $i; sleep .1; done"], stdout=subprocess.PIPE, env=environment)
time.sleep(2)
stop_server()
time.sleep(0.5)
serve()
check("a command survives a restart of the server", job.communicate(timeout=60)[0].split() == [str(i).encode() for i in range(1, 51)])

common.keep_agent_as_it_is()
agent = subprocess.run(["powershell", "-c", "Set-Service ssh-agent -StartupType Manual; Start-Service ssh-agent; (Get-Service ssh-agent).Status"], capture_output=True, text=True)
print("ssh-agent:", agent.stdout.strip(), agent.stderr.strip()[:200])
ssh_add = os.path.join(os.environ["SystemRoot"], "System32", "OpenSSH", "ssh-add.exe")  # Git has another one
subprocess.run(["icacls", key, "/reset"], capture_output=True)
subprocess.run(["icacls", key, "/inheritance:r", "/grant:r", os.environ["USERNAME"] + ":F"], capture_output=True)
added = os.path.join(tmp, "added.pub")  # to take only this key out of the agent again
with open(added, "w") as f:
    f.write(public + "\n")
common.later(subprocess.run, [ssh_add, "-d", added])
print(subprocess.run([ssh_add, key], capture_output=True, text=True))
print(run("--keys").stdout.decode())
os.rename(key, key + ".hidden")
os.remove(key + ".pub")
done = run("-p", "4440", "-l", "root", "-n", ip, "echo with the agent")
check("a key in the agent of Windows", done.stdout == b"with the agent\n", str(done))
done = run("-p", "4440", "-l", "root", "-n", "-A", ip, "ssh-add -l; ssh-add -D")
check("lending that agent", b"ED25519" in done.stdout and b"test key" in done.stdout, str(done))
check("but not for removing keys", b"test key" in subprocess.run([ssh_add, "-l"], capture_output=True).stdout)
stop_server()
sys.exit(failed)
