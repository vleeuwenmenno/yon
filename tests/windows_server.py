"""Runs a server on Windows and connects to it from the same machine: windows_server.py DIRECTORY
The directory holds yon.exe, yond.exe, yond-login.exe and yon-session.exe. Needs pywinpty and pyte."""
import http.server, os, re, secrets, subprocess, sys, threading, time, urllib.request
import windows_common as common

common.only_in_hosted_ci()
import psutil
import pyte
from winpty import PtyProcess

common.watch(420)
at = os.path.abspath(sys.argv[1])
yon, yond = os.path.join(at, "yon.exe"), os.path.join(at, "yond.exe")
failed = False
HOST = "127.0.0.1"


def check(name, ok, detail=""):
    global failed
    failed |= not ok
    print(f"  {'ok   ' if ok else 'WRONG'} {name}  {detail if not ok else ''}", flush=True)


tmp = common.temporary()
environment = common.own_settings(tmp, "APPDATA", "LOCALAPPDATA")
allowed = os.path.join(tmp, "authorized_keys")  # besides the user's own, which we leave alone
common.later(lambda: common.end(common.from_directory(at)))
# Addresses of this run alone, by which we know our own pings.
net = f"127.{secrets.randbelow(200) + 20}.{secrets.randbelow(200) + 20}"
first_ping, later_ping = f"{net}.1", f"{net}.2"


def key(name):
    path = os.path.join(tmp, name)
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", name, "-f", path], check=True)
    return path, open(path + ".pub").read().strip()


(mine, public), (other, other_public), (limited, limited_public) = key("mine"), key("other"), key("limited")
with open(allowed, "w") as f:
    f.write(f'{public}\nrestrict,command="echo only-this" {limited_public}\n')


def serve():
    process = subprocess.Popen([yond, "--user", "--listen", HOST, "--authorized-keys", allowed], stderr=subprocess.PIPE, text=True, encoding="utf-8", env=environment)
    print(process.stderr.readline().strip(), flush=True)
    threading.Thread(target=lambda: [print("server:", line.strip(), flush=True) for line in process.stderr], daemon=True).start()
    return process


server = serve()
settings = os.path.join(environment["APPDATA"], "yon")
os.makedirs(settings, exist_ok=True)
with open(os.path.join(settings, "known_hosts"), "a") as f:
    f.write(f"[{HOST}]:4440 " + open(os.path.join(environment["LOCALAPPDATA"], "yon", "host_key.pub")).read())
options = ["-p", "4440", "-l", os.environ["USERNAME"]]


def run(*arguments, key=mine, **more):
    return subprocess.run([yon, *options, "-i", key, *arguments], capture_output=True, timeout=60, env=environment, **more)


# WMI can take 45 seconds for one snapshot on Windows ARM. Read only the
# matching processes directly so we can observe shutdown within 20 seconds.
def ours(name, matches):
    found = []
    for process in psutil.process_iter(["name"]):
        try:
            if (process.info["name"] or "").lower() == name and matches(process):
                found.append((str(process.pid), name))
        except psutil.NoSuchProcess:
            pass
    return found


def sessions():
    path = os.path.realpath(os.path.join(at, "yon-session.exe"))
    return len(ours("yon-session.exe", lambda p: os.path.normcase(p.exe()) == os.path.normcase(path)))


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


done = run("-n", HOST, "Write-Output hello; [Console]::Error.WriteLine('oops'); exit 7")
check("a command, its output and status", (done.stdout.split(), done.stderr.split(), done.returncode) == ([b"hello"], [b"oops"], 7), str(done))
check("characters beyond ASCII", "é│😀" in run("-n", HOST, "'é│😀'").stdout.decode("utf-8", "replace"), str(run("-n", HOST, "'é│😀'")))
done = run(HOST, "$input | ForEach-Object { \"got $_\" }", input=b"one\ntwo\n")
check("input", done.stdout.split() == [b"got", b"one", b"got", b"two"], str(done))
check("runs as this user", os.environ["USERNAME"].lower() in run("-n", HOST, "whoami").stdout.decode().lower())
check("another key is refused", b"none of your keys" in run("-n", HOST, "echo in", key=other).stderr)
done = run("-n", HOST, "echo free", key=limited)
check("a limited key runs only its command", done.stdout.split() == [b"only-this"], str(done))
check("and makes no tunnels", b"not allowed" in run("-N", "-L", "4571:localhost:1", HOST, key=limited).stderr)
subprocess.run(["icacls", allowed, "/grant", "*S-1-1-0:(M)"], capture_output=True)
check("keys that others can write do not count", b"none of your keys" in run("-n", HOST, "echo in").stderr)
subprocess.run(["icacls", allowed, "/remove", "*S-1-1-0"], capture_output=True)
check("and do again after that", run("-n", HOST, "echo in").stdout.split() == [b"in"])
time.sleep(1)
remaining = sessions()
check("nothing is left behind", remaining == 0, str(remaining))

w = Window(*options, "-i", mine, HOST)
check("a prompt", w.wait(r"^PS .*> *$"), w.text())
w.type("echo typed-$(6*7) é│😀\r")
check("typing", w.wait(r"^typed-42 *$|^typed-42 é│"), w.text())
w.type("$Host.UI.RawUI.WindowSize.Width\r")
check("the size of the window", w.wait(r"^100 *$"), w.text())
w.process.setwinsize(25, 80)
w.screen.resize(25, 80)
time.sleep(1.5)
w.type("cls; $Host.UI.RawUI.WindowSize.Width\r")
check("and a new size", w.wait(r"^80 *$"), w.text())
w.type(f"ping -t {first_ping}\r")
w.wait("bytes=32|time<")
w.type("\x03")
time.sleep(1)
w.type("echo after-ping\r")
check("Ctrl-C stops a program there", w.wait(r"^after-ping *$"), w.text())
w.type("cls; $s = Read-Host -AsSecureString 'Secret'; echo got-$($s.Length)\r")
w.wait("^Secret:")
time.sleep(0.5)
shown = []
for letter in "hunter2":
    w.type(letter)
    for _ in range(10):
        time.sleep(0.02)
        shown.append(w.text())
w.type("\r")
check("a password is never shown", w.wait("^got-7") and not any(re.search("Secret:.*[hunter2]", text) for text in shown), w.text())
w.type("cls; cmd\r")
w.wait(r"^\S:\\.*>$")
w.type("echo in cmd\r")
check("a program that reads lines", w.wait(r"^in cmd"), w.text())
w.type("exit\r")
time.sleep(1)
w.type("1..200\r")
check("much output", w.wait(r"^200 *$"), w.text())

server.kill()
server.wait()
time.sleep(1)
server = serve()
w.type("echo still-here\r")
check("a session survives a restart of the server", w.wait(r"^still-here *$", 30), w.text())
w.type("exit 5\r")
check("the status of the shell", w.ended() == 5, str(w.process.exitstatus))



def pings():
    return ours("ping.exe", lambda p: any(arg in (first_ping, later_ping) for arg in p.cmdline()))


common.later(lambda: common.end(pings()))


# Several times, because it depends on what ends first. Windows gives programs some seconds to end.
for n in range(6):
    leaving = Window(*options, "-i", mine, HOST)
    leaving.wait(r"^PS .*> *$")
    leaving.type(f"ping -t {later_ping}\r")
    check("ping started", leaving.wait(r"(?m)^.*" + re.escape(later_ping) + r".*TTL=", 10), leaving.text())
    leaving.type("\r~.")
    leaving.ended()
    start = time.monotonic()
    while True:
        remaining, running = sessions(), pings()
        elapsed = time.monotonic() - start
        if not (remaining or running) or elapsed >= 20:
            break
        time.sleep(0.2)
    check(f"leaving ends what runs there, after {elapsed:.1f} s", not remaining and not running, f"{remaining} {running}")
    common.end(running)


data = os.urandom(5_000_000)


class Files(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_):
        pass


web = http.server.ThreadingHTTPServer(("127.0.0.1", 4559), Files)
threading.Thread(target=web.serve_forever, daemon=True).start()
tunnel = subprocess.Popen([yon, *options, "-i", mine, "-N", "-L", "4560:localhost:4559", HOST], stderr=subprocess.DEVNULL, env=environment)
time.sleep(3)
got = [urllib.request.urlopen("http://127.0.0.1:4560/", timeout=30).read() for _ in range(3)]
check("a tunnel", all(g == data for g in got))
tunnel.kill()

common.keep_agent_as_it_is()
subprocess.run(["powershell", "-c", "Set-Service ssh-agent -StartupType Manual; Start-Service ssh-agent"], capture_output=True)
ssh_add = os.path.join(os.environ["SystemRoot"], "System32", "OpenSSH", "ssh-add.exe")
subprocess.run(["icacls", other, "/reset"], capture_output=True)
subprocess.run(["icacls", other, "/inheritance:r", "/grant:r", os.environ["USERNAME"] + ":F"], capture_output=True)
common.later(subprocess.run, [ssh_add, "-d", other + ".pub"])
subprocess.run([ssh_add, other], capture_output=True)
command = f"$env:SSH_AUTH_SOCK; & '{ssh_add}' -l; & '{ssh_add}' -D"
done = run("-A", "-n", HOST, command)
check("lending an SSH agent", b"yon-agent" in done.stdout and b"other" in done.stdout, str(done))
check("but not for removing keys", b"other" in subprocess.run([ssh_add, "-l"], capture_output=True).stdout)
time.sleep(2)  # to hear that the last ones left
remaining = sessions()
check("only the tunnel is left, whose client was killed and could come back", remaining == 1, str(remaining))
server.kill()
sys.exit(failed)
