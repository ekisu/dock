"""Exercise differential rotation with runner.py and a synthetic importer."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

src = Path(__file__).resolve().parents[1] / "src"
runner = (src / "runner.py").read_text().replace('Path("/dev/shm")', 'Path.home()')
consumer = (src / "devenv/consumer.py").read_text().replace('Path("/dev/shm")', 'Path.home()')


def wait(predicate):
    end = time.monotonic() + 5
    while not predicate():
        assert time.monotonic() < end, "consumer did not converge"
        time.sleep(.05)


with tempfile.TemporaryDirectory() as tmp:
    env = dict(PATH=os.environ["PATH"], HOME=tmp)
    events = Path(tmp) / "events"
    importer = Path(tmp) / "import"
    importer.write_text(f"""#!{sys.executable}
import json, pathlib, sys
pathlib.Path("grant").write_text(json.load(sys.stdin)["access"])
""")
    importer.chmod(0o700)
    command = """import os, pathlib, sys, time
home = pathlib.Path.home()
assert "DOCK_SECRETS_DIR" not in os.environ
value = (home / "grant").read_text()
assert value.startswith("fake-") and (sys.argv[2] != "0" or value == "fake-job")
with open(sys.argv[1], "a") as log:
    print(home, file=log)
time.sleep(float(sys.argv[2]))
"""
    expiry = int(time.time()) + 600

    def grant(token):
        return json.dumps(dict(access="fake-" + token, account="test", expires=expiry))

    def lease(action, token="", seconds=60):
        subprocess.run([sys.executable, "-ISc", runner, "lease", action, "openai", str(seconds)],
                       env=env, input=grant(token), text=True, check=True, stdout=subprocess.DEVNULL)

    def args(scope, delay):
        return [sys.executable, "-ISc", consumer, scope, "openai", str(importer),
                sys.executable, "-ISc", command, str(events), str(delay)]

    def homes():
        return list(map(Path, events.read_text().splitlines())) if events.exists() else []

    proc = subprocess.Popen(args("workspace", 60), env=env)
    try:
        lease("grant", "a")
        wait(lambda: len(homes()) == 1)
        first = homes()[0]
        lease("renew", "a", 120)
        time.sleep(.65)
        assert homes() == [first] and first.exists()
        lease("renew", "b")
        wait(lambda: len(homes()) == 2)
        assert not first.exists()
        lease("revoke")
        wait(lambda: not homes()[1].exists())
        lease("grant", "c", 2)
        wait(lambda: len(homes()) == 3)
        wait(lambda: not homes()[2].exists())
        assert proc.poll() is None
    finally:
        proc.terminate()
        proc.wait(timeout=3)
    lease("grant", "workspace")
    try:
        assert subprocess.run(args("job", 0), env=env, stderr=subprocess.DEVNULL).returncode != 0
        subprocess.run([sys.executable, "-ISc", runner, "run", "test", "10", "openai",
                        *args("job", 0)], env=env, input=grant("job"), text=True, check=True)
        assert len(homes()) == 4 and not homes()[-1].exists()
    finally:
        lease("revoke")
print("Consumer integration passed")
