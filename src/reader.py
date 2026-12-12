# One-shot reader typed into a fresh Codex Cloud terminal. Only the request is
# data; it never becomes shell source. No network, resident daemon or files.
import hashlib, json, os, subprocess, textwrap
header = "\033[2J\033[H0123456789abcdef" + TAG
print(header, flush=True)
try:
    raw = bytes.fromhex(input())
    if hashlib.sha256(raw).hexdigest() != EXPECTED:
        raise ValueError("input checksum mismatch")
    cwd, revision, argv = json.loads(raw)
    os.chdir(cwd)
    git = subprocess.check_output(["git", "rev-parse", "--show-toplevel", "HEAD"], text=True)
    if git.splitlines() != [cwd, revision] or os.getcwd() != cwd:
        raise ValueError("checkout root or revision mismatch")
    result = subprocess.run(argv, stdin=subprocess.DEVNULL, capture_output=True, timeout=20)
    if len(result.stdout) + len(result.stderr) > 1500:
        raise ValueError("command completed but output exceeds 1500 bytes")
    data = bytes([result.returncode % 256]) + len(result.stdout).to_bytes(2, "big") + result.stdout + result.stderr
except Exception as error:
    data = b"\x00\xff\xff" + str(error).encode()[:512]
frame = hashlib.sha256(TAG.encode() + data).hexdigest() + data.hex()
print(header + format(len(frame), "04x") + "\n" + "\n".join(textwrap.wrap(frame, 96)))
