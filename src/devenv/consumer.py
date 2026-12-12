"""Run one consumer per distinct active grant. No credentials in Nix or argv."""
import contextlib
import fcntl
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

SHM = Path("/dev/shm")
stopping = False


def cancel(*_):
    global stopping
    stopping = True


def snapshot(root, scope, provider):
    # Cooperate with runner.py's exclusive rotation/revocation lock. Resolve
    # both files under the same generation even if renew races this read.
    try:
        fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    except FileNotFoundError:
        return None
    try:
        fcntl.flock(fd, fcntl.LOCK_SH)
        directory = (root / provider).resolve(strict=True)
        if directory.parent != root or (scope == "workspace" and not directory.name.startswith(".lease-")):
            raise ValueError("invalid lease path")
        meta = json.loads((directory / "metadata.json").read_bytes())
        if (meta["version"], meta["scope"], meta["provider"]) != (1, scope, provider):
            raise ValueError("invalid lease metadata")
        grant = json.loads((directory / "secret").read_bytes())
        if min(meta["expiresAt"], grant["expires"]) > time.time():
            return grant
    except FileNotFoundError:
        return None
    finally:
        os.close(fd)


def stop(child):
    with contextlib.suppress(ProcessLookupError):
        os.killpg(child.pid, signal.SIGTERM)
    try:
        child.wait(timeout=.75)
    except subprocess.TimeoutExpired:
        pass
    with contextlib.suppress(ProcessLookupError):
        os.killpg(child.pid, signal.SIGKILL)
    child.wait()


def run(scope, provider, importer, *command):
    if scope == "job":
        if not os.environ.get("DOCK_SECRETS_DIR"):
            raise ValueError("missing job lease")
        root = Path(os.environ["DOCK_SECRETS_DIR"])
    else:
        root = SHM / f"dock-{os.getuid()}" / "workspace"

    def current():
        return snapshot(root, scope, provider)

    while not stopping:
        grant = current()
        if not grant:
            if scope == "job":
                raise ValueError("job lease unavailable")
            time.sleep(.25)
            continue
        with tempfile.TemporaryDirectory(dir=SHM, prefix="dock-consumer-") as home:
            env = {k: v for k, v in os.environ.items() if k.lower() in {
                "path", "lang", "term", "http_proxy", "https_proxy", "no_proxy",
                "node_extra_ca_certs", "ssl_cert_file", "ssl_cert_dir", "requests_ca_bundle"}}
            env.update(HOME=home, TMPDIR=home, OPENCODE_DISABLE_AUTOUPDATE="true")
            # An importer can take longer than the remaining lease lifetime.
            # Supervise it just like the harness; never forward its output.
            with tempfile.TemporaryFile(dir=home) as payload:
                payload.write(json.dumps(grant).encode())
                payload.seek(0)
                child = subprocess.Popen([importer], cwd=home, env=env, stdin=payload,
                                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                         start_new_session=True)
                try:
                    deadline = time.monotonic() + 30
                    while child.poll() is None and not stopping and grant == current():
                        if time.monotonic() >= deadline:
                            raise ValueError("import timeout")
                        time.sleep(.1)
                finally:
                    stop(child)
            if stopping or grant != current():
                continue
            if child.returncode:
                raise ValueError("import failed")
            child = subprocess.Popen(command, env=env, start_new_session=True)
            try:
                while not stopping and grant == current():
                    try:
                        return child.wait(timeout=.25)
                    except subprocess.TimeoutExpired:
                        pass
            finally:
                stop(child)
            if scope == "job":
                return 1
    return 0


if __name__ == "__main__":
    os.umask(0o077)
    signal.signal(signal.SIGTERM, cancel)
    signal.signal(signal.SIGINT, cancel)
    try:
        sys.exit(run(*sys.argv[1:]))
    except Exception:
        sys.exit("Dock consumer: unavailable or invalid lease, importer or command")
