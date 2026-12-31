"""Installs the service on Windows and logs in to it from the same machine: windows_service.py DIRECTORY
Needs an administrator, pywinpty and pyte. It makes two users, and leaves them there."""
import atexit, base64, faulthandler, os, re, subprocess, sys, tempfile, threading, time
import pyte
from winpty import PtyProcess

faulthandler.dump_traceback_later(500, exit=True)  # tells where it hangs
at = os.path.abspath(sys.argv[1])
yon, yond = os.path.join(at, "yon.exe"), os.path.join(at, "yond.exe")
data = os.path.join(os.environ["ProgramData"], "yon")
os.environ.pop("PSModulePath", None)  # of a newer PowerShell, with which the old one does not work
failed = False
HOST = "127.0.0.1"
PASSWORD = "0nly-4-Test!"  # with more than 14 characters, Windows asks a question


def check(name, ok, detail=""):
    global failed
    failed |= not ok
    print(f"  {'ok   ' if ok else 'WRONG'} {name}  {detail if not ok else ''}", flush=True)


def tool(*arguments):
    return subprocess.run(arguments, capture_output=True, text=True, errors="replace", timeout=90)


def powershell(script):
    return tool("powershell", "-NoProfile", "-Command", script)


tmp = tempfile.mkdtemp()


def key(name):
    path = os.path.join(tmp, name)
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", name, "-f", path], check=True)
    return path, open(path + ".pub").read().strip()


(mine, public), (other, other_public), (strong, strong_public) = key("mine"), key("other"), key("strong")


def as_user(user, command):
    """Runs a command the ordinary way, with a password. The first time makes the user's folder."""
    out = os.path.join(r"C:\Users\Public", f"{user}.txt")
    secret = f"(New-Object PSCredential('{user}', (ConvertTo-SecureString '{PASSWORD}' -AsPlainText -Force)))"
    said = powershell(f"Start-Process cmd -ArgumentList '/c {command} > {out} 2>&1' -Credential {secret} -LoadUserProfile -Wait -WorkingDirectory C:\\")
    return open(out, errors="replace").read() if os.path.exists(out) else said.stderr


for user, keys in [("alice", public), ("dana", public + "\n" + other_public)]:
    print(tool("net", "user", user, PASSWORD, "/add"))
    if user == "dana":
        powershell("Add-LocalGroupMember -SID S-1-5-32-544 -Member dana")
    print(user, as_user(user, "whoami").strip())
    os.makedirs(rf"C:\Users\{user}\.ssh", exist_ok=True)
    with open(rf"C:\Users\{user}\.ssh\authorized_keys", "w") as f:
        f.write(keys + "\n")
    tool("icacls", rf"C:\Users\{user}\.ssh", "/setowner", user, "/T")  # as if they had made it
tool("net", "user", "newcomer", PASSWORD, "/add")  # has never signed in

done = tool(yond, "--install", "--listen", HOST)
check("installing", done.returncode == 0, str(done))
time.sleep(2)
for name in ["yond", "yond-login"]:
    check(f"{name} runs", "RUNNING" in tool("sc.exe", "query", name).stdout, tool("sc.exe", "query", name).stdout)


def logs():
    for name in ["yond.log", "login.log"]:
        path = os.path.join(data, "log", name)
        print(f"--- {name}:", open(path, errors="replace").read() if os.path.exists(path) else "missing", flush=True)


atexit.register(logs)
settings = os.path.join(os.environ["APPDATA"], "yon")
os.makedirs(settings, exist_ok=True)
with open(os.path.join(settings, "known_hosts"), "a") as f:
    f.write(f"[{HOST}]:444 " + open(os.path.join(data, "host_key.pub")).read())


def run(user, *arguments, key=mine, **more):
    try:
        return subprocess.run([yon, "-l", user, "-i", key, HOST, *arguments], capture_output=True, timeout=60, stdin=subprocess.DEVNULL, **more)
    except subprocess.TimeoutExpired as e:
        return subprocess.CompletedProcess(e.args, None, e.stdout or b"", e.stderr or b"timeout")


def said(user, command, key=mine):
    done = run(user, command, key=key)
    return (done.stdout + done.stderr).decode("utf-8", "replace").strip()


ADMIN = "([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)"
first = said("alice", "whoami")
check("alice is alice", first.endswith("\\alice") and "\\" in first, first)
check("in her own folder", said("alice", "$env:USERPROFILE; $env:USERNAME").split() == [r"C:\Users\alice", "alice"], said("alice", "$env:USERPROFILE; $env:USERNAME"))
check("with her own registry", said("alice", "New-Item HKCU:\\Software\\yontest -Force | Out-Null; Test-Path HKCU:\\Software\\yontest") == "True")
check("and no administrator", said("alice", ADMIN) == "False", said("alice", ADMIN))
check("dana's own file gives ordinary rights", said("dana", ADMIN) == "False", said("dana", ADMIN))
check("so she cannot change the system", "denied" in said("dana", "New-Item C:\\Windows\\yontest.txt").lower())
done = tool(yond, "--allow-administrator", strong_public)
check("allowing a key for administrators", done.returncode == 0, str(done))
for place in [data, os.path.join(data, "administrators_authorized_keys"), os.path.join(data, "yond.toml"), r"C:\Program Files\yon", r"C:\Program Files\yon\yond-login.exe"]:
    owner = powershell(f"(Get-Acl '{place}').GetOwner([Security.Principal.SecurityIdentifier]).Value").stdout.strip()
    check(f"{place} belongs to the administrators", owner == "S-1-5-32-544", owner)
check("the file for administrators gives all rights", said("dana", ADMIN, key=strong) == "True", said("dana", ADMIN, key=strong))
check("but only to administrators", "none of your keys" in said("alice", "whoami", key=strong))
check("a key of someone else", "none of your keys" in said("alice", "whoami", key=other))
check("no such user", "none of your keys" in said("nobody", "whoami"))
check("a user who never signed in", "none of your keys" in said("newcomer", "whoami"))
check("SYSTEM is no user", "none of your keys" in said("SYSTEM", "whoami"))
tool("net", "user", "alice", "/active:no")
check("a disabled account", "none of your keys" in said("alice", "whoami"))
tool("net", "user", "alice", "/active:yes")
check("and enabled again", said("alice", "whoami").endswith("\\alice"))

seen = as_user("alice", f"type {data}\\host_key")
check("alice cannot read the host key", "denied" in seen.lower(), seen)
seen = as_user("alice", f"dir {data}\\sessions")
check("nor look at sessions", "denied" in seen.lower() or "not found" in seen.lower(), seen)
PIPE = r"ProtectedPrefix\Administrators\yon-login"


def script_of(user, script):
    return as_user(user, "powershell -NoProfile -EncodedCommand " + base64.b64encode(("$ProgressPreference='SilentlyContinue';" + script).encode("utf-16-le")).decode())


CONNECT = "try { $p = New-Object IO.Pipes.NamedPipeClientStream '.', '%s', 'InOut'; $p.Connect(3000); 'IN' } catch { $_.Exception.InnerException.GetType().Name }"
MAKE = "try { $p = New-Object IO.Pipes.NamedPipeServerStream '%s', 'InOut', 10; 'MADE' } catch { $_.Exception.InnerException.GetType().Name }"
check("alice can use pipes at all", script_of("alice", MAKE % "test-of-alice").strip() == "MADE", script_of("alice", MAKE % "test-of-alice"))
seen = script_of("alice", CONNECT % PIPE)
check("but not talk to the login service", seen.strip() == "UnauthorizedAccessException", seen)
seen = script_of("alice", MAKE % PIPE)
check("nor pose as it", seen.strip() == "UnauthorizedAccessException", seen)
tool("sc.exe", "stop", "yond-login")
time.sleep(1)
seen = script_of("alice", MAKE % PIPE)
check("not even while it is stopped", seen.strip() == "UnauthorizedAccessException", seen)
tool("sc.exe", "start", "yond-login")
time.sleep(1)
check("which works again after that", said("alice", "whoami").endswith("\\alice"))
who = tool("sc.exe", "qc", "yond").stdout
check("the network service has an account of its own", r"NT SERVICE\yond" in who, who)
rule = tool("netsh", "advfirewall", "firewall", "show", "rule", "name=yon server").stdout
check("the firewall lets in only that", "444" in rule and HOST in rule, rule)


class Window:
    """A console that someone looks at."""

    def __init__(self, *arguments, cols=100, rows=30):
        self.screen = pyte.Screen(cols, rows)
        self.stream = pyte.Stream(self.screen)
        self.process = PtyProcess.spawn([yon, *arguments], dimensions=(rows, cols))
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


w = Window("-l", "alice", "-i", mine, HOST)
check("a prompt", w.wait(r"^PS .*alice.*> *$"), w.text())
w.type("echo typed-$(6*7)\r")
check("typing", w.wait(r"^typed-42 *$"), w.text())
two = Window("-l", "dana", "-i", mine, HOST)
check("two users at once", two.wait(r"^PS .*dana.*> *$"), two.text())
tool("sc.exe", "stop", "yond")
time.sleep(4)
check("the client hears that the service restarts", w.wait("is restarting"), w.text())
tool("sc.exe", "start", "yond")
w.type("echo still-here\r")
check("a session survives a restart of the service", w.wait(r"^still-here *$", 30), w.text())
tool("taskkill", "/F", "/IM", "yond.exe")
w.type("echo and-a-crash\r")
check("and a crash", w.wait(r"^and-a-crash *$", 40), w.text())
tool("sc.exe", "stop", "yond-login")
time.sleep(1)
tool("sc.exe", "start", "yond-login")
time.sleep(1)
check("and a restart of the login service", said("alice", "whoami").endswith("\\alice") and w.process.isalive())
done = tool(yond, "--install")
print(tool("sc.exe", "query", "yond").stdout)
check("updating while a session runs", done.returncode == 0, str(done))
w.type("echo after-update\r")
check("does not end it", w.wait(r"^after-update *$", 40), w.text())
w.type("exit 5\r")
check("the status of the shell", w.ended() == 5, str(w.process.exitstatus))
two.type("exit\r")
two.ended()
time.sleep(2)
left = [name for name in os.listdir(os.path.join(data, "sessions")) if os.path.isdir(os.path.join(data, "sessions", name))]
check("nothing is left behind", not left and "yon-session" not in tool("tasklist").stdout, str(left))

with open(os.path.join(data, "yond.toml"), "a") as f:
    f.write('allow_users = ["Dana"]\n')
check("a user whom the settings leave out", "none of your keys" in said("alice", "whoami"))
check("and one they let in", said("dana", "whoami").endswith("\\dana"))
done = tool(yond, "--uninstall")
time.sleep(1)
check("removing", done.returncode == 0 and "1060" in tool("sc.exe", "query", "yond").stdout + tool("sc.exe", "query", "yond").stderr, str(done))
sys.exit(failed)
