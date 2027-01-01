"""What tests/windows*.py share. They add users, services and keys, so they run only on a machine
that GitHub made for one job and throws away after it, and they still take away what they made."""
import atexit, faulthandler, os, secrets, shutil, subprocess, sys, tempfile, threading

_undo, _lock = [], threading.Lock()


def only_in_hosted_ci():
    if os.environ.get("GITHUB_ACTIONS") != "true" or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted":
        sys.exit("this changes the machine, so it runs only on a GitHub-hosted runner, in GitHub Actions")


def later(action, *arguments):
    """Does this when the test ends, the last one first."""
    _undo.append((action, arguments))


def clean_up():
    with _lock:
        while _undo:
            action, arguments = _undo.pop()
            try:
                action(*arguments)
            except Exception as e:
                print(f"cleaning up: {e!r}", flush=True)


def watch(seconds):
    """Ends a test that hangs: tells where, and cleans up."""
    def give_up():
        faulthandler.dump_traceback()
        threading.Timer(60, os._exit, [1]).start()  # if cleaning up hangs too
        clean_up()
        os._exit(1)

    timer = threading.Timer(seconds, give_up)
    timer.daemon = True
    timer.start()
    atexit.register(clean_up)


def temporary():
    path = tempfile.mkdtemp()
    later(shutil.rmtree, path, True)
    return path


def own_settings(tmp, *names):
    """An environment in which yon and yond keep their files in `tmp`, not with those of the user."""
    environment = dict(os.environ)
    for name in names:
        environment[name] = os.path.join(tmp, name)
        os.makedirs(environment[name], exist_ok=True)
    return environment


def password():
    """At most 14 characters, or `net user` asks a question, and of the kinds Windows wants."""
    word = "Aa1_" + secrets.token_hex(5)
    print(f"::add-mask::{word}", flush=True)  # GitHub keeps it out of the log
    return word


def powershell(script):
    environment = {k: v for k, v in os.environ.items() if k.upper() != "PSMODULEPATH"}  # of a newer PowerShell
    return subprocess.run(["powershell", "-NoProfile", "-Command", script], capture_output=True, text=True, errors="replace", timeout=90, env=environment)


def processes(where, *, names=()):
    """The processes that match, as (id, name). `where` is a PowerShell condition on Win32_Process."""
    # Filtering inside WMI avoids fetching every process on the ARM runner.
    query = " OR ".join(f"Name='{name}'" for name in names)
    select = f' -Filter "{query}"' if query else ""
    done = powershell(f"$ErrorActionPreference = 'Stop'; Get-CimInstance Win32_Process{select} | Where-Object {{ {where} }} | ForEach-Object {{ \"$($_.ProcessId) $($_.Name)\" }}")
    if done.returncode:
        raise RuntimeError(done.stderr)  # or it would look as if there are none
    return [tuple(line.split(" ", 1)) for line in done.stdout.splitlines() if line]


def from_directory(directory):
    """The processes whose program is in this directory: ours, and not another with the same name."""
    start = os.path.realpath(directory).rstrip("\\") + "\\"
    return processes(f"$_.ExecutablePath -and $_.ExecutablePath.StartsWith('{start}', 'OrdinalIgnoreCase')")


def end(found):
    for pid, _ in found:
        subprocess.run(["taskkill", "/F", "/PID", pid], capture_output=True)


def keep_agent_as_it_is():
    """Puts the SSH agent of Windows back in the state in which it is now."""
    before = powershell("$s = Get-Service ssh-agent; \"$($s.StartType) $($s.Status)\"").stdout.split()
    if len(before) != 2:
        raise RuntimeError("cannot tell how the SSH agent is set up")
    start, status = before
    stop = "" if status == "Running" else "Stop-Service ssh-agent; "
    later(powershell, f"{stop}Set-Service ssh-agent -StartupType {start}")
