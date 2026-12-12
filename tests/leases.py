"""Exercise the actual remote helper with synthetic grants and a private root."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

runner = (Path(__file__).resolve().parents[1] / "src/runner.py").read_text()
runner = runner.replace('Path("/dev/shm")', 'Path.home()')
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp) / f"dock-{os.getuid()}"
    link = root / "workspace/openai"
    def call(*args, value=None, code=0):
        payload = dict(access=value, account="demo", expires=int(time.time()) + 3600)
        p = subprocess.run([sys.executable, "-ISc", runner, *args],
                           env=dict(os.environ, HOME=tmp), timeout=8, capture_output=True,
                           input=json.dumps(payload) if value else "", text=True)
        assert p.returncode == code, (args, p.stderr)
        assert "fixture-" not in p.stdout + p.stderr
        return p.stdout.strip()

    call("lease", "grant", "openai", "60", value="fixture-one")
    first = link.resolve(strict=True)
    assert (first / "secret").stat().st_mode & 0o777 == 0o600
    call("lease", "grant", "openai", "60", value="fixture-two", code=1)
    assert json.loads((link / "secret").read_text())["access"] == "fixture-one"
    assert json.loads(call("lease", "ls", "json"))[0]["provider"] == "openai"
    probe = 'test -f "$DOCK_SECRETS_DIR/openai/secret" && echo "$DOCK_SECRETS_DIR"'
    path = call("run", "test", "5", "openai", "sh", "-ec", probe, value="fixture-job")
    assert path and not Path(path).exists() and first.exists()
    call("lease", "renew", "openai", "60", value="fixture-two")
    assert not first.exists() and json.loads((link / "secret").read_text())["access"] == "fixture-two"
    call("lease", "revoke", "openai")
    assert not link.is_symlink() and not list(link.parent.iterdir())
    call("lease", "renew", "openai", "60", value="fixture-one", code=1)
    call("lease", "grant", "openai", "1", value="fixture-three")
    # No ls/revoke: cleanup must continue after the SSH client exits.
    deadline = time.monotonic() + 5
    while list(link.parent.iterdir()) and time.monotonic() < deadline:
        time.sleep(.1)
    assert not list(link.parent.iterdir())
    print("Lease integration passed")