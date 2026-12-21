"""One-shot Linux SSH entrypoint. No command, credential or environment in job metadata."""
import contextlib
import fcntl
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import stat
import sys
import tempfile
import time

BASE = Path.home() / ".local" / "share" / "dock"
JOBS = BASE / "jobs"
ROOT = Path("/dev/shm") / f"dock-{os.getuid()}"


def private(path):
    path.mkdir(mode=0o700, exist_ok=True)
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError("unsafe Dock secrets directory")
    return path


def materialize(directory, provider, grant, seconds, scope):
    expires = int(time.time()) + seconds
    if seconds <= 0 or expires > grant["expires"]:
        raise ValueError("insufficient remaining authorization")
    meta = dict(version=1, provider=provider, scope=scope, expiresAt=expires)
    directory.mkdir(mode=0o700)
    (directory / "secret").write_text(json.dumps(grant))
    (directory / "metadata.json").write_text(json.dumps(meta))
    return meta


@contextlib.contextmanager
def locked(root):
    fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        yield fd
    finally:
        os.close(fd)


def current(link):
    if not link.is_symlink():
        return None
    directory = link.resolve(strict=True)
    if directory.parent != link.parent or not directory.name.startswith(".lease-"):
        raise ValueError("invalid lease generation")
    meta = json.loads((directory / "metadata.json").read_text())
    if meta["expiresAt"] <= time.time():
        remove(link)
        return None
    return {k: meta[k] for k in ("version", "provider", "scope", "expiresAt")}


def remove(link):
    generation = link.readlink()
    if generation.parent != Path(".") or not generation.name.startswith(".lease-"):
        raise ValueError("invalid lease generation")
    link.unlink()
    shutil.rmtree(link.parent / generation)


def watch(link, lock):
    # One detached reaper per active provider. Re-read after renewals.
    if os.fork():
        return
    try:
        os.close(lock)
        os.setsid()
        with open(os.devnull, "rb") as null:
            for fd in (0, 1, 2):
                os.dup2(null.fileno(), fd)
        while True:
            time.sleep(1)
            with locked(link.parent):
                if not current(link):
                    break
    finally:
        os._exit(0)


def workspace_lease(action, provider, *args):
    root = private(private(ROOT) / "workspace")
    with locked(root) as lock:
        if action == "ls":
            rows = [row for path in sorted(root.iterdir())
                    if path.is_symlink() and (row := current(path))]
            if provider == "json":
                print(json.dumps(rows))
            else:
                print("PROVIDER\tEXPIRES (UTC)")
                for row in rows:
                    print(row["provider"], time.strftime("%FT%TZ", time.gmtime(row["expiresAt"])), sep="\t")
            return 0
        if provider != "openai":
            raise ValueError("unknown provider")
        link = root / provider
        previous = current(link)
        if action == "revoke":
            if previous:
                remove(link)
            return 0
        if action == "grant" and previous:
            raise ValueError("lease already active; use renew")
        if action == "renew" and not previous:
            raise ValueError("no active lease; use grant")
        if action not in ("grant", "renew"):
            raise ValueError("unknown lease action")
        old = link.readlink() if previous else None
        directory = root / (".lease-" + os.urandom(16).hex())
        pending = directory.with_name(directory.name + ".new")
        try:
            meta = materialize(directory, provider, json.load(sys.stdin), int(args[0]), "workspace")
            pending.symlink_to(directory.name)
            if not previous:
                watch(link, lock)
            pending.replace(link)
        except BaseException:
            pending.unlink(missing_ok=True)
            shutil.rmtree(directory, ignore_errors=True)
            raise
        if old:
            shutil.rmtree(root / old)
        print(provider, "expires", time.strftime("%FT%TZ", time.gmtime(meta["expiresAt"])))
    return 0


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


def manage(action, key, *args):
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
        # Follow resumes at a byte offset. The client reads the job's exit code
        # with status, because SSH reports its own failures as 255.
        with (job / "output").open("rb") as out:
            if action == "follow":
                out.seek(int(args[0]))
            while True:
                state = status(job)
                shutil.copyfileobj(out, sys.stdout.buffer)
                sys.stdout.buffer.flush()
                if action == "logs" or state != "running":
                    return 0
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
                jobs = private(private(ROOT) / "jobs")
                path = stack.enter_context(tempfile.TemporaryDirectory(dir=jobs))
                materialize(Path(path) / source, source, grant, seconds, "job")
                env = dict(os.environ, DOCK_SECRETS_DIR=path)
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
    if action == "lease":
        return workspace_lease(key, *args)
    JOBS.mkdir(parents=True, exist_ok=True, mode=0o700)
    if action in ("run", "detach"):
        return launch(JOBS / key if action == "detach" else None,
                      int(args[0]), args[1], args[2:])
    return manage(action, key, *args)


try:
    sys.exit(main())
except (ValueError, OSError, subprocess.SubprocessError) as error:
    sys.exit(f"dock: {error}")
