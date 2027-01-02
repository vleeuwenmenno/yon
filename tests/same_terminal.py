"""Does yon leave the same terminal behind as running the program directly?
Compares screen, scrollback and colours in tmux. Needs tmux and ssh-keygen, and `cargo build --release` first."""
import difflib, os, shutil, subprocess, sys, tempfile, time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = ROOT + "/target/release/"
PORT = "47441"
tmp = tempfile.mkdtemp(prefix="yon.")
shell = f"exec bash --noprofile --rcfile {tmp}/rc -i"
env = {**os.environ, "HOME": tmp}
for name in ("SSH_AUTH_SOCK", "XDG_CONFIG_HOME", "XDG_STATE_HOME"):
    env.pop(name, None)


def write(name, text, mode=0o600):
    os.makedirs(os.path.dirname(f"{tmp}/{name}"), mode=0o700, exist_ok=True)
    with open(f"{tmp}/{name}", "w") as f:
        f.write(text)
    os.chmod(f"{tmp}/{name}", mode)


def tmux(*args):
    return subprocess.run(["tmux", "-L", "yon-check", "-f", "/dev/null", *args], capture_output=True, text=True, env=env).stdout


def play(command, steps):
    """Types the steps into a terminal where `command` runs. Returns what is left, as text and with colours."""
    tmux("new-session", "-d", "-x", "80", "-y", "24", 'env PS1="local> " bash --noprofile --norc -i')
    tmux("set", "-g", "status", "off")
    tmux("set", "-g", "history-limit", "50000")
    time.sleep(0.5)
    for line in ["for i in 1 2 3 4 5; do echo my own line $i; done", command]:
        tmux("send-keys", line, "Enter")
        time.sleep(1)
    for step in steps:
        if isinstance(step, tuple):
            tmux("resize-window", "-y", str(step[0]))
            time.sleep(0.6)
        elif isinstance(step, (int, float)):
            time.sleep(step)
        else:
            tmux("send-keys", "-l", step)
            tmux("send-keys", "Enter")
            time.sleep(0.7)
    time.sleep(0.8)
    result = [tmux("capture-pane", "-p", *colours, "-S", "-") for colours in ([], ["-e"])]
    tmux("kill-server")
    time.sleep(0.2)
    return [[line.rstrip() for line in r.rstrip().split("\n") if tmp not in line] for r in result]


CASES = {
    "simple": ["echo hello"],
    "height changes": ["seq 1 200", (12,), (24,), (48,), (24,), (48,), (24,)],
    "long output": ["seq 1 500", 1, "echo done"],
    "colours and wide": [r"printf '\e[31mred\e[0m \e[1;44mblue\e[0m \e[38;2;1;200;3mrgb\e[0m 日本語 é ok\n'", "ls --color=always /usr | head -5"],
    "full-screen program": ["seq 1 30", "vim -u NONE -N -n", "ihello", "\x1b:q!", "echo after"],
    "clear": ["seq 1 10", "clear", "echo cleared"],
    "fast flood": ["seq 1 6000", 2, "echo done"],
}

write("rc", "PS1='$ '\nunset HISTFILE\n")
write(".bash_profile", shell + "\n")
write(".profile", shell + "\n")
write(".zprofile", shell + "\n")
write(".config/fish/config.fish", f"status is-interactive; and {shell}\n")
write(".config/yon/config.toml", f'port = {PORT}\n[hosts."127.0.0.1"]\nkey = "~/key"\n')
subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", tmp + "/key"], check=True)
write("direct", f"#!/bin/bash\n{shell}\n", 0o700)
write("yon", f"#!/bin/bash\nexec {BIN}yon 127.0.0.1\n", 0o700)
server = subprocess.Popen([BIN + "yond", "--user", "--listen", f"127.0.0.1:{PORT}", "--authorized-keys", tmp + "/key.pub"], env=env, stderr=subprocess.PIPE, text=True)
fingerprint = server.stderr.readline().split()[-1]
bad = 0
try:
    # Answers the question about the server's key.
    if not any(fingerprint in line for line in play(tmp + "/yon", ["yes", "exit"])[0]):
        sys.exit("the client did not show the server's fingerprint")
    for name, steps in CASES.items():
        (want, want_colours), (have, have_colours) = play(tmp + "/direct", steps + ["exit"]), play(tmp + "/yon", steps + ["exit"])
        verdict = "DIFFERENT" if want != have else "same text, DIFFERENT COLOURS" if want_colours != have_colours else "same"
        bad += verdict != "same"
        print(f"{name:22}{verdict}  ({len(want)} lines)", flush=True)
        if verdict != "same":
            pair = (want, have) if want != have else (want_colours, have_colours)
            print("\n".join(list(difflib.unified_diff(*map(lambda l: [repr(x) for x in l], pair), "direct", "yon", lineterm="", n=1))[:20]))
finally:
    server.kill()
    shutil.rmtree(tmp, ignore_errors=True)
sys.exit(bad)
