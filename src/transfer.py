"""One-way stream over SSH. Archive names are relative to a fixed destination."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile


def selected(root):
    if not shutil.which("git"):
        if any((p / ".git").exists() for p in (root, *root.parents)):
            raise ValueError("install git to respect ignore rules")
        return None
    if subprocess.run(["git", "rev-parse", "--is-inside-work-tree"], cwd=root,
                      stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode:
        if any((p / ".git").exists() for p in (root, *root.parents)):
            raise ValueError("cannot resolve Git worktree")
        return None
    names = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
        cwd=root)
    return set(os.fsdecode(names).split("\0"))


def send(root, push):
    if root.is_symlink() or not (root.is_file() or root.is_dir()):
        raise ValueError("expected a regular file or directory")
    allowed = selected(root.resolve()) if push and root.is_dir() else None
    with tarfile.open(fileobj=sys.stdout.buffer, mode="w|", dereference=True) as tar:
        tar.add(root, arcname=".", recursive=False)
        if root.is_file():
            return

        def fail(error):
            raise error

        for base, dirs, files in os.walk(root, onerror=fail):
            dirs[:] = [d for d in dirs if d != ".git" and not (Path(base) / d).is_symlink()]
            for name in files + (dirs if allowed is None else []):
                path = Path(base) / name
                rel = str(path.relative_to(root))
                if name == ".git" or (allowed is not None and rel not in allowed):
                    continue
                if not path.is_symlink() and (path.is_file() or path.is_dir()):
                    tar.add(path, arcname=rel, recursive=False)


def receive(root):
    with tarfile.open(fileobj=sys.stdin.buffer, mode="r|") as tar:
        directory = False
        for i, entry in enumerate(tar):
            rel = Path(entry.name)
            if (rel.is_absolute() or ".." in rel.parts or ".git" in rel.parts
                    or not (entry.isdir() or entry.isfile())):
                raise ValueError("unsafe archive entry")
            if not i:
                if rel.parts:
                    raise ValueError("missing archive root")
                directory = entry.isdir()
            elif not directory or not rel.parts:
                raise ValueError("invalid archive layout")
            target = root
            for part in rel.parts:
                if target.is_symlink():
                    raise ValueError("symlink in destination")
                target /= part
            if target.is_symlink():
                raise ValueError("symlink destination")
            if entry.isdir():
                target.mkdir(parents=True, exist_ok=True)
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            with tempfile.NamedTemporaryFile(dir=target.parent, delete=False) as out:
                try:
                    shutil.copyfileobj(tar.extractfile(entry), out)
                    out.flush()
                    os.fchmod(out.fileno(), entry.mode & 0o777)
                    os.replace(out.name, target)
                finally:
                    Path(out.name).unlink(missing_ok=True)


try:
    mode, name = sys.argv[1:]
    if mode == "receive":
        receive(Path(name))
    else:
        send(Path(name), mode == "push")
except (OSError, ValueError, tarfile.TarError, subprocess.CalledProcessError) as error:
    sys.exit(f"dock transfer: {error}")