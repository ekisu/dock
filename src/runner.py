"""One-shot Linux SSH entrypoint. No command, credential or environment in job metadata."""
import contextlib
import fcntl
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.request

VERSION = "2.5.1"
SHA256 = "68a16c6e3c1ee6d1872bfdc8d5f42aeedfed863cfff3fc4a69e895678d9e025b"
BASE = Path.home() / ".local" / "share" / "dock"
JOBS = BASE / "jobs"


def verified(path):
    if not path.is_file() or path.is_symlink():
        return False
    h = hashlib.sha256()
    with path.open("rb") as src:
        for block in iter(lambda: src.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest() == SHA256


def opencode():
    if platform.machine() != "x86_64" or sys.platform != "linux":
        raise ValueError("automatic OpenCode setup requires Linux x86_64")
    binary = BASE / ("opencode-" + VERSION)
    if verified(binary):
        return str(binary)
    url = f"https://registry.npmjs.org/@opencode/cli-linux-x64/-/cli-linux-x64-{VERSION}.tgz"
    with tempfile.TemporaryDirectory(dir=BASE) as tmp:
        path = Path(tmp) / "opencode"
        with urllib.request.urlopen(url, timeout=60) as resp, tarfile.open(fileobj=resp, mode="r|gz") as archive:
            for member in archive:
                if member.name == "package/bin/opencode" and member.isfile():
                    with path.open("wb") as out:
                        shutil.copyfileobj(archive.extractfile(member), out)
                    break
        if not verified(path):
            raise ValueError("OpenCode checksum mismatch")
        path.chmod(0o700)
        path.replace(binary)
    return str(binary)


def authorize(binary, home, grant):
    # Private standalone store, never the user's shared OpenCode service.
    keep = {"path", "lang", "term", "http_proxy", "https_proxy", "no_proxy",
            "node_extra_ca_certs", "ssl_cert_file", "ssl_cert_dir", "requests_ca_bundle"}
    env = {k: v for k, v in os.environ.items() if k.lower() in keep}
    env.update(HOME=home, TMPDIR=home, OPENCODE_DISABLE_AUTOUPDATE="true")
    value = dict(type="oauth", methodID="chatgpt-headless", access=grant["access"],
                 expires=grant["expires"] * 1000, refresh="", metadata={"accountId": grant["account"]})
    entry = dict(id="cred_" + os.urandom(13).hex(), integrationID="openai",
                 label="dock", active=True, value=value)
    result = subprocess.run([binary, "auth", "import", "--standalone"], cwd=home, env=env,
                            input=json.dumps([entry]).encode(), stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL, timeout=30)
    if result.returncode:
        raise ValueError("OpenCode rejected temporary authorization")
    return env


def record(job, status):
    tmp = job / "next"
    tmp.write_text(status)
    tmp.replace(job / "status")


def status(job):
    state = (job / "status").read_text()
    if state == "running":
        with (job / "lock").open() as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return state
            state = (job / "status").read_text()
            if state == "running":
                return "unknown"
    return state


def manage(action, key):
    if action == "list":
        for job in sorted(JOBS.glob(key + ":*")):
            if (job / "status").is_file():
                print(job.name, status(job), sep="\t")
        return 0
    job = JOBS / key
    if not (job / "status").is_file():
        raise ValueError("unknown remote job")
    if action == "status":
        print(status(job))
    elif action == "cancel":
        if status(job) != "running":
            raise ValueError("job is not running")
        (job / "cancel").touch()
    else:
        with (job / "output").open("rb") as out:
            while True:
                state = status(job)
                shutil.copyfileobj(out, sys.stdout.buffer)
                sys.stdout.buffer.flush()
                if action == "logs":
                    return 0
                if state != "running":
                    return 1 if state == "unknown" else int(state.split()[-1])
                time.sleep(.2)
    return 0


def supervise(cmd, env, job, seconds, ready):
    cancelled = False

    def stop(*args):
        nonlocal cancelled
        cancelled = True

    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(sig, stop)
    deadline = time.monotonic() + seconds if seconds else None
    child = subprocess.Popen(cmd, env=env, start_new_session=True)
    if job:
        record(job, "running")
        os.write(ready, b"1")
        os.close(ready)
    while child.poll() is None:
        if cancelled or (job and (job / "cancel").exists()):
            state, code = "cancelled", 130
        elif deadline and time.monotonic() >= deadline:
            state, code = "timed-out", 124
        else:
            try:
                child.wait(timeout=.2)
            except subprocess.TimeoutExpired:
                pass
            continue
        with contextlib.suppress(ProcessLookupError):
            os.killpg(child.pid, signal.SIGTERM)
        try:
            child.wait(timeout=2)
        except subprocess.TimeoutExpired:
            os.killpg(child.pid, signal.SIGKILL)
            child.wait()
        return state, code
    code = child.returncode
    return ("failed" if code else "completed"), (128 - code if code < 0 else code)


def launch(job, seconds, source, cmd):
    env = None
    grant = json.load(sys.stdin) if source == "openai" else None
    if cmd[0] == "opencode":
        cmd[0] = opencode()
    if grant:
        if cmd[1] != "run":
            raise ValueError("expected opencode run")
        if not any(x in ("--model", "-m") or x.startswith("--model=") for x in cmd):
            cmd[2:2] = ["--model", "openai/gpt-6.2-astra-fast"]
        cmd.insert(2, "--standalone")
    if job:
        job.mkdir()
        lock = (job / "lock").open("w")
        fcntl.flock(lock, fcntl.LOCK_EX)
        read_fd, ready = os.pipe()
        if os.fork():
            os.close(ready)
            if not os.read(read_fd, 1):
                raise ValueError("remote startup failed; see dock logs " + job.name)
            print(job.name)
            return 0
        os.close(read_fd)
        os.setsid()
        with open(os.devnull, "rb") as null, (job / "output").open("wb") as log:
            os.dup2(null.fileno(), 0)
            os.dup2(log.fileno(), 1)
            os.dup2(log.fileno(), 2)
    else:
        ready = None
    try:
        with contextlib.ExitStack() as stack:
            if grant:
                home = stack.enter_context(tempfile.TemporaryDirectory(dir="/dev/shm"))
                env = authorize(cmd[0], home, grant)
                if time.time() + seconds > grant["expires"]:
                    raise ValueError("insufficient remaining authorization")
            state, code = supervise(cmd, env, job, seconds, ready)
    except Exception:
        if job:
            record(job, "failed 1")
        raise
    if job:
        record(job, f"{state} {code}")
    return code


def main():
    action, key, *args = sys.argv[1:]
    os.umask(0o077)
    JOBS.mkdir(parents=True, exist_ok=True, mode=0o700)
    if action in ("run", "detach"):
        return launch(JOBS / key if action == "detach" else None,
                      int(args[0]), args[1], args[2:])
    return manage(action, key)


try:
    sys.exit(main())
except (ValueError, OSError, subprocess.SubprocessError, tarfile.TarError) as error:
    sys.exit(f"dock: {error}")
