"""Measure OpenSSH sftp over yon's command channel. Run with tests/moving.sh python3 sftp.py."""
import os
from pathlib import Path
import shlex
import statistics
import subprocess
import tempfile
import time

bin_dir = Path(__file__).resolve().parents[1] / "target/release"
sftp = next(p for p in (Path("/usr/lib/ssh/sftp-server"), Path("/usr/lib/openssh/sftp-server"),
                        Path("/usr/libexec/openssh/sftp-server")) if p.exists())
client = ["nsenter", "-t", os.environ["CLIENT"], "-n"]
with tempfile.TemporaryDirectory() as temp:
    d = Path(temp)
    env = dict(HOME=temp, XDG_RUNTIME_DIR=temp, PATH="/usr/bin:/bin", SHELL="/bin/sh", USER="root")
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", d / "k"], check=True)
    server = subprocess.Popen([bin_dir / "yond", "--user", "--listen", "10.9.0.1",
                               "--authorized-keys", d / "k.pub"], env=env)
    try:
        time.sleep(0.5)
        config = d / ".config/yon"
        config.mkdir(mode=0o700, parents=True)
        (config / "known_hosts").write_text("[10.9.0.1]:4440 " + (d / ".local/state/yon/host_key.pub").read_text())
        # -D runs a program on stdin/stdout instead of launching ssh.
        wrapper = d / "transport"
        args = [bin_dir / "yon", "-p", "4440", "-i", d / "k", "root@10.9.0.1", sftp]
        wrapper.write_text("#!/bin/sh\nPATH=/nonexistent\nexec " + shlex.join(map(str, args)) + "\n")
        wrapper.chmod(0o700)
        data = os.urandom(16 * 1024**2)
        (d / "original").write_bytes(data)
        for command, output in [(f"put original {d}/remote", "remote"), (f"get {d}/remote copy", "copy")]:
            times = []
            for _ in range(3):
                (d / output).unlink(missing_ok=True)
                start = time.monotonic()
                subprocess.run([*client, "sftp", "-q", "-b", "-", "-D", wrapper], cwd=d, env=env,
                               input=command+"\n", text=True, check=True, timeout=90)
                times.append(time.monotonic() - start)
                assert (d / output).read_bytes() == data
            print(command.split()[0], times, f"{16 / statistics.median(times):.2f} MiB/s", flush=True)
    finally:
        server.terminate()
        server.wait(timeout=5)
