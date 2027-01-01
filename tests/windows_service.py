"""Installs the service on Windows and logs in to it from the same machine: windows_service.py DIRECTORY
Needs an administrator, pywinpty and pyte. It makes users and installs the service, and removes both."""
import base64, os, re, secrets, shutil, subprocess, sys, threading, time
import windows_common as common

common.only_in_hosted_ci()
import pyte
from winpty import PtyProcess

common.watch(500)
at = os.path.abspath(sys.argv[1])
yon, yond = os.path.join(at, "yon.exe"), os.path.join(at, "yond.exe")
data = os.path.join(os.environ["ProgramData"], "yon")
programs = os.path.join(os.environ["ProgramFiles"], "yon")
failed = False
HOST = "127.0.0.1"
PASSWORD = common.password()
# Names of this run alone, so that no account that is there already is changed.
ALICE, DANA, NEWCOMER = (name + secrets.token_hex(3) for name in ["alice", "dana", "newcomer"])
TRIAL = rf"C:\Windows\yontest-{secrets.token_hex(4)}.txt"


def check(name, ok, detail=""):
    global failed
    failed |= not ok
    print(f"  {'ok   ' if ok else 'WRONG'} {name}  {detail if not ok else ''}", flush=True)


def tool(*arguments):
    return subprocess.run(arguments, capture_output=True, text=True, errors="replace", timeout=90)


powershell = common.powershell

# Installing would change what is there, and cleaning up would remove it.
there = [path for path in [data, programs] if os.path.exists(path)]
there += [name for name in ["yond", "yond-login"] if "1060" not in tool("sc.exe", "query", name).stdout]
if there:
    sys.exit(f"yon is here already, so this would change it: {there}")
tmp = common.temporary()
environment = common.own_settings(tmp, "APPDATA")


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


def add_user(user):
    done = tool("net", "user", user, PASSWORD, "/add")  # do not print it: it holds the password
    if done.returncode:
        sys.exit(f"cannot make {user}: {done.stderr}")
    common.later(remove_user, user)


def remove_user(user):
    tool("taskkill", "/F", "/FI", f"USERNAME eq {user}")
    profile = powershell(f"Get-CimInstance Win32_UserProfile | Where-Object LocalPath -eq 'C:\\Users\\{user}' | Remove-CimInstance")
    done = tool("net", "user", user, "/delete")
    out = os.path.join(r"C:\Users\Public", f"{user}.txt")
    if os.path.exists(out):
        os.remove(out)
    if profile.returncode or done.returncode:
        print(f"left behind of {user}: {profile.stderr} {done.stderr}", flush=True)


for user, keys in [(ALICE, public), (DANA, public + "\n" + other_public)]:
    add_user(user)
    if user == DANA:
        powershell(f"Add-LocalGroupMember -SID S-1-5-32-544 -Member {DANA}")
    print(user, as_user(user, "whoami").strip())
    os.makedirs(rf"C:\Users\{user}\.ssh", exist_ok=True)
    with open(rf"C:\Users\{user}\.ssh\authorized_keys", "w") as f:
        f.write(keys + "\n")
    tool("icacls", rf"C:\Users\{user}\.ssh", "/setowner", user, "/T")  # as if they had made it
add_user(NEWCOMER)  # has never signed in


def remove_service():
    tool(yond, "--uninstall")
    common.end(common.from_directory(programs))
    time.sleep(1)
    for path in [data, programs]:
        shutil.rmtree(path, ignore_errors=True)
        if os.path.exists(path):
            print(f"left behind: {path}", flush=True)


common.later(remove_service)
common.later(lambda: common.end(common.from_directory(at)))
common.later(lambda: os.path.exists(TRIAL) and os.remove(TRIAL))
done = tool(yond, "--install", "--listen", HOST)
check("installing", done.returncode == 0, str(done))
time.sleep(2)
for name in ["yond", "yond-login"]:
    check(f"{name} runs", "RUNNING" in tool("sc.exe", "query", name).stdout, tool("sc.exe", "query", name).stdout)


def check_descriptions():
    for name, phrase in [("yond", "remote terminal"), ("yond-login", "SSH keys")]:
        result = tool("sc.exe", "qdescription", name)
        check(f"{name} has a description", result.returncode == 0 and phrase in result.stdout, str(result))


check_descriptions()


def logs():
    for name in ["yond.log", "login.log"]:
        path = os.path.join(data, "log", name)
        print(f"--- {name}:", open(path, errors="replace").read() if os.path.exists(path) else "missing", flush=True)


common.later(logs)
settings = os.path.join(environment["APPDATA"], "yon")
os.makedirs(settings, exist_ok=True)
with open(os.path.join(settings, "known_hosts"), "a") as f:
    f.write(f"[{HOST}]:444 " + open(os.path.join(data, "host_key.pub")).read())


def run(user, *arguments, key=mine, **more):
    try:
        return subprocess.run([yon, "-l", user, "-i", key, HOST, *arguments], capture_output=True, timeout=60, stdin=subprocess.DEVNULL, env=environment, **more)
    except subprocess.TimeoutExpired as e:
        return subprocess.CompletedProcess(e.args, None, e.stdout or b"", e.stderr or b"timeout")


def said(user, command, key=mine):
    done = run(user, command, key=key)
    return (done.stdout + done.stderr).decode("utf-8", "replace").strip()


ADMIN = "([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)"
before = tool("sc.exe", "queryex", "yond").stdout
conflict = tool(yond, "--install", "--listen", "192.0.2.1")
after = tool("sc.exe", "queryex", "yond").stdout
check("a conflicting update leaves the running service alone", conflict.returncode != 0 and "--listen" in conflict.stderr and before == after and "RUNNING" in after, str(conflict))
first = said(ALICE, "whoami")
check("alice is alice", first.endswith("\\" + ALICE) and "\\" in first, first)
check("in her own folder", said(ALICE, "$env:USERPROFILE; $env:USERNAME").split() == [rf"C:\Users\{ALICE}", ALICE], said(ALICE, "$env:USERPROFILE; $env:USERNAME"))
check("with her own registry", said(ALICE, "New-Item HKCU:\\Software\\yontest -Force | Out-Null; Test-Path HKCU:\\Software\\yontest") == "True")
check("and no administrator", said(ALICE, ADMIN) == "False", said(ALICE, ADMIN))
check("dana's own file gives ordinary rights", said(DANA, ADMIN) == "False", said(DANA, ADMIN))
check("so she cannot change the system", "denied" in said(DANA, f"New-Item {TRIAL}").lower())
done = tool(yond, "--allow-administrator", strong_public)
check("allowing a key for administrators", done.returncode == 0, str(done))
for place in [data, os.path.join(data, "administrators_authorized_keys"), os.path.join(data, "yond.toml"), r"C:\Program Files\yon", r"C:\Program Files\yon\yond-login.exe"]:
    owner = powershell(f"(Get-Acl '{place}').GetOwner([Security.Principal.SecurityIdentifier]).Value").stdout.strip()
    check(f"{place} belongs to the administrators", owner == "S-1-5-32-544", owner)
check("the file for administrators gives all rights", said(DANA, ADMIN, key=strong) == "True", said(DANA, ADMIN, key=strong))
check("but only to administrators", "none of your keys" in said(ALICE, "whoami", key=strong))
check("a key of someone else", "none of your keys" in said(ALICE, "whoami", key=other))
check("no such user", "none of your keys" in said("nobody", "whoami"))
check("a user who never signed in", "none of your keys" in said(NEWCOMER, "whoami"))
check("SYSTEM is no user", "none of your keys" in said("SYSTEM", "whoami"))
tool("net", "user", ALICE, "/active:no")
check("a disabled account", "none of your keys" in said(ALICE, "whoami"))
tool("net", "user", ALICE, "/active:yes")
check("and enabled again", said(ALICE, "whoami").endswith("\\" + ALICE))

seen = as_user(ALICE, f"type {data}\\host_key")
check("alice cannot read the host key", "denied" in seen.lower(), seen)
seen = as_user(ALICE, f"dir {data}\\sessions")
check("nor look at sessions", "denied" in seen.lower() or "not found" in seen.lower(), seen)
PIPE = r"ProtectedPrefix\Administrators\yon-login"


def script_of(user, script):
    return as_user(user, "powershell -NoProfile -EncodedCommand " + base64.b64encode(("$ProgressPreference='SilentlyContinue';" + script).encode("utf-16-le")).decode())


CONNECT = "try { $p = New-Object IO.Pipes.NamedPipeClientStream '.', '%s', 'InOut'; $p.Connect(3000); 'IN' } catch { $_.Exception.InnerException.GetType().Name }"
MAKE = "try { $p = New-Object IO.Pipes.NamedPipeServerStream '%s', 'InOut', 10; 'MADE' } catch { $_.Exception.InnerException.GetType().Name }"
check("alice can use pipes at all", script_of(ALICE, MAKE % "test-of-alice").strip() == "MADE", script_of(ALICE, MAKE % "test-of-alice"))
seen = script_of(ALICE, CONNECT % PIPE)
check("but not talk to the login service", seen.strip() == "UnauthorizedAccessException", seen)
seen = script_of(ALICE, MAKE % PIPE)
check("nor pose as it", seen.strip() == "UnauthorizedAccessException", seen)
tool("sc.exe", "stop", "yond-login")
time.sleep(1)
seen = script_of(ALICE, MAKE % PIPE)
check("not even while it is stopped", seen.strip() == "UnauthorizedAccessException", seen)
tool("sc.exe", "start", "yond-login")
time.sleep(1)
check("which works again after that", said(ALICE, "whoami").endswith("\\" + ALICE))
who = tool("sc.exe", "qc", "yond").stdout
check("the network service has an account of its own", r"NT SERVICE\yond" in who, who)
rule = tool("netsh", "advfirewall", "firewall", "show", "rule", "name=yon server").stdout
check("the firewall lets in only that", "444" in rule and HOST in rule, rule)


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


w = Window("-l", ALICE, "-i", mine, HOST)
check("a prompt", w.wait(rf"^PS .*{ALICE}.*> *$"), w.text())
w.type("echo typed-$(6*7)\r")
check("typing", w.wait(r"^typed-42 *$"), w.text())
two = Window("-l", DANA, "-i", mine, HOST)
check("two users at once", two.wait(rf"^PS .*{DANA}.*> *$"), two.text())
tool("sc.exe", "stop", "yond")
time.sleep(4)
check("the client hears that the service restarts", w.wait("is restarting"), w.text())
tool("sc.exe", "start", "yond")
w.type("echo still-here\r")
check("a session survives a restart of the service", w.wait(r"^still-here *$", 30), w.text())
common.end(found for found in common.from_directory(programs) if found[1] == "yond.exe")
w.type("echo and-a-crash\r")
check("and a crash", w.wait(r"^and-a-crash *$", 40), w.text())
tool("sc.exe", "stop", "yond-login")
time.sleep(1)
tool("sc.exe", "start", "yond-login")
time.sleep(1)
check("and a restart of the login service", said(ALICE, "whoami").endswith("\\" + ALICE) and w.process.isalive())
for name in ["yond", "yond-login"]:
    changed = tool("sc.exe", "description", name, "old")
    check(f"set old description for {name}", changed.returncode == 0, str(changed))
done = tool(yond, "--install")
check_descriptions()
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
running = [name for _, name in common.from_directory(programs) if name.startswith("yon-session")]
check("nothing is left behind", not left and not running, f"{left} {running}")

with open(os.path.join(data, "yond.toml"), "a") as f:
    f.write(f'allow_users = ["{DANA.capitalize()}"]\n')
check("a user whom the settings leave out", "none of your keys" in said(ALICE, "whoami"))
check("and one they let in", said(DANA, "whoami").endswith("\\" + DANA))
# A VPN address that is absent at boot must not prevent service removal.
settings_file = os.path.join(data, "yond.toml")
with open(settings_file, "w") as config:
    config.write('listen = ["192.0.2.1"]\n')
done = tool(yond, "--install")
check("service starts before VPN", done.returncode == 0, str(done))
for _ in range(50):
    with open(os.path.join(data, "log", "yond.log"), errors="replace") as log:
        if "192.0.2.1:444 is not there yet" in log.read():
            break
    time.sleep(0.2)
else:
    check("service waited for the address", False)
done = tool(yond, "--uninstall")
time.sleep(1)
check("removing", done.returncode == 0 and "1060" in tool("sc.exe", "query", "yond").stdout + tool("sc.exe", "query", "yond").stderr, str(done))
sys.exit(failed)
