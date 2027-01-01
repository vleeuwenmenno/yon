"""Run by moving.sh. Tunnels and a borrowed SSH agent, 266 ms from the server."""
import hashlib, os, re, shutil, signal, subprocess, sys, tempfile, threading, time, socketserver

BIN = os.path.dirname(os.path.dirname(os.path.abspath(__file__))) + "/target/release/"
tmp = tempfile.mkdtemp(prefix="yt.")
enter = ["nsenter", "-t", os.environ["CLIENT"], "-n"]
env = {k: v for k, v in os.environ.items() if k not in ("SSH_AUTH_SOCK", "XDG_STATE_HOME", "XDG_CONFIG_HOME")}
env.update(HOME=tmp, XDG_RUNTIME_DIR=tmp, PATH=tmp + "/bin:" + env["PATH"], SHELL="/bin/sh")
os.mkdir(tmp + "/bin")
with open(tmp + "/bin/ssh", "w") as f:  # the real one may not read its settings in here
    f.write("#!/bin/sh\necho hostname 10.9.0.1; echo user root\n")
os.chmod(tmp + "/bin/ssh", 0o755)
subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", tmp + "/k"], check=True)
os.mkdir(tmp + "/.ssh", 0o700)
shutil.copy(tmp + "/k.pub", tmp + "/.ssh/authorized_keys")
SIZE = 30_000_000
DATA = os.urandom(1 << 20) * (SIZE >> 20)
failed = False


def check(name, ok, detail=""):
    global failed
    failed |= not ok
    print(f"  {'ok   ' if ok else 'WRONG'} {name:52} {detail}", flush=True)


class Files(socketserver.StreamRequestHandler):
    """Answers `N` with N bytes, and anything else with itself."""

    def handle(self):
        line = self.rfile.readline()
        try:
            self.wfile.write(DATA[: int(line)] if line.strip().isdigit() else line)
        except OSError:
            pass


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = daemon_threads = True
    request_queue_size = 100


files = Server(("127.0.0.1", 9000), Files)
threading.Thread(target=files.serve_forever, daemon=True).start()
CLIENT = """
import socket, sys, time, hashlib, threading
def ask(line):
    start = time.monotonic(); s = socket.create_connection(("127.0.0.1", int(sys.argv[1]))); s.sendall(line); first = None; h = hashlib.md5(); n = 0
    try:
        while part := s.recv(1 << 16):
            first = first or time.monotonic() - start; n += len(part); h.update(part)
    except OSError as e: return f"broke:{type(e).__name__}", n, first or 0, time.monotonic() - start
    return h.hexdigest(), n, first or 0, time.monotonic() - start
if len(sys.argv) > 3:
    out = []; t = [threading.Thread(target=lambda i=i: out.append(ask(f"hello {i}\\n".encode())[1] == len(f"hello {i}\\n"))) for i in range(int(sys.argv[3]))]
    [x.start() for x in t]; [x.join() for x in t]; print(sum(out))
else: print(*ask(sys.argv[2].encode() + b"\\n"))
"""


def ask(*arguments):
    return subprocess.Popen([*enter, sys.executable, "-c", CLIENT, *map(str, arguments)], stdout=subprocess.PIPE, text=True)


def answer(process, wait=60):
    try:
        return process.communicate(timeout=wait)[0].split()
    except subprocess.TimeoutExpired:
        process.kill()
        return ["timeout", 0, 0, 0]


def serve():
    process = subprocess.Popen([BIN + "yond", "--user", "--listen", "10.9.0.1"], env=env, stderr=subprocess.DEVNULL)
    time.sleep(0.4)
    return process


def client(sh):
    subprocess.run([*enter, "sh", "-c", sh], check=True)


server = serve()
yon = [*enter, BIN + "yon", "-p", "4440", "-i", tmp + "/k"]
os.makedirs(tmp + "/.config/yon", mode=0o700)
with open(tmp + "/.config/yon/known_hosts", "w") as f:
    os.fchmod(f.fileno(), 0o600)
    f.write("[10.9.0.1]:4440 " + open(tmp + "/.local/state/yon/host_key.pub").read())
tunnel = subprocess.Popen([*yon, "-N", "-L", "8080:127.0.0.1:9000", "-L", "8081:127.0.0.1:1", "x"], env=env, stderr=subprocess.PIPE)
time.sleep(2)
md5 = hashlib.md5(DATA).hexdigest()
hello = answer(ask(8080, "hello"))
check("one round trip to the first byte", hello[1] == "6" and float(hello[2]) < 0.45, f"{float(hello[2]):.2f} s")
got = answer(ask(8080, SIZE))
check("30 MB arrive whole", got[0] == hashlib.md5(DATA[:SIZE]).hexdigest(), f"{SIZE / 1e6 / float(got[3]):.1f} MB/s")
check("150 at once", answer(ask(8080, "", 150)) == ["150"])
start = time.monotonic()
check("a port where nobody listens breaks at once", answer(ask(8081, "hello"))[0].startswith("broke"), f"{time.monotonic() - start:.2f} s")

moving = ask(8080, SIZE)
time.sleep(1)
client("ip route replace 10.9.0.1 via 10.2.0.1; ip link set c1 down")
got = answer(moving)
check("a download through a change of network", got[1] == str(len(DATA[:SIZE])), f"{got[0]} {got[1]} bytes, {got[3]} s")
broken = ask(8080, SIZE)
time.sleep(1)
server.terminate(); server.wait(); server = serve()
got = answer(broken)
check("a download through a restart breaks, not ends", got[0].startswith("broke"), f"{got[0]} {got[1]} bytes")
start = time.monotonic()
check("and the next one works", answer(ask(8080, "hello"))[1] == "6", f"{time.monotonic() - start:.2f} s")
tunnel.send_signal(signal.SIGINT)
check("Ctrl-C ends it", tunnel.wait(5) == 130)
time.sleep(1.5)
check("and the session on the server", subprocess.run(["pgrep", "-x", "yon-session"], capture_output=True).stdout == b"")

agent = subprocess.run(["ssh-agent", "-s", "-a", tmp + "/agent"], capture_output=True, text=True, check=True).stdout
os.environ["AGENT"] = re.search(r"AGENT_PID=(\d+)", agent)[1]
env["SSH_AUTH_SOCK"] = tmp + "/agent"
subprocess.run(["ssh-add", "-q", tmp + "/k"], env=env, check=True)
script = f"ssh-add -l; echo text > {tmp}/t; ssh-keygen -q -Y sign -n x -f {tmp}/k.pub {tmp}/t 2>&1; head -1 {tmp}/t.sig; ssh-add -D 2>&1; echo $?"
os.rename(tmp + "/k", tmp + "/hidden")
run = lambda *a: subprocess.run([*a], env=env, capture_output=True, text=True, timeout=60)
lent = run(*enter, BIN + "yon", "-p", "4440", "-A", "x", script).stdout
check("the agent lists and signs", "ED25519" in lent and "BEGIN SSH SIGNATURE" in lent, "" if "BEGIN" in lent else lent)
check("but does not remove keys", lent.strip().endswith("1") and "ED25519" in run("ssh-add", "-l").stdout, lent.strip().splitlines()[-2])
without = run(*enter, BIN + "yon", "-p", "4440", "x", "ssh-add -l; echo ${SSH_AUTH_SOCK:-none}").stdout
check("without -A there is none", without.strip() == "none", without)

job = subprocess.Popen([*enter, BIN + "yon", "-p", "4440", "x", "sleep 60"], env=env, stderr=subprocess.PIPE, text=True)
time.sleep(2)
start = time.monotonic()
server.send_signal(signal.SIGUSR1)
said = job.communicate(timeout=10)[1]
check("a machine that stops says so", "shutting down" in said and job.returncode == 255, f"{time.monotonic() - start:.2f} s: {said.strip()}")
os.kill(int(os.environ["AGENT"]), signal.SIGTERM)
shutil.rmtree(tmp)
sys.exit(failed)
