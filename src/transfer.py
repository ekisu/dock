"""One-way stream over SSH. Archive names are relative to a fixed destination."""
import errno
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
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
    return set(os.fsdecode(names).split("\0")) - {""}


def _resolve_symlink(path, rel, ancestors):
    try:
        target = path.resolve(strict=True)
    except RuntimeError:
        raise ValueError(f"symlink cycle: {rel}") from None
    except OSError as error:
        if error.errno == errno.ELOOP:
            raise ValueError(f"symlink cycle: {rel}") from None
        if error.errno in (errno.ENOENT, errno.ENOTDIR):
            raise ValueError(f"broken symlink: {rel}") from None
        raise ValueError(f"cannot resolve symlink {rel}: {error}") from None
    try:
        info = target.stat()
    except OSError as error:
        raise ValueError(f"broken symlink: {rel}") from None
    if stat.S_ISDIR(info.st_mode):
        key = (info.st_dev, info.st_ino)
        if key in ancestors:
            raise ValueError(f"symlink cycle: {rel}")
        return target, True, key
    if stat.S_ISREG(info.st_mode):
        return target, False, None
    raise ValueError(f"special file through symlink: {rel}")


def _send_plan(root, push, dereference):
    if root.is_symlink() or not (root.is_file() or root.is_dir()):
        raise ValueError("expected a regular file or directory")
    allowed = selected(root.resolve()) if push and root.is_dir() else None
    if root.is_file():
        return [(".", root, False)]

    entries = [(".", root, True)]
    symlinks = []
    root_info = root.stat()
    root_key = (root_info.st_dev, root_info.st_ino)

    def walk(directory, prefix, ancestors, unfiltered):
        try:
            with os.scandir(directory) as iterator:
                children = sorted(iterator, key=lambda child: child.name)
        except OSError as error:
            raise error
        for child in children:
            if child.name == ".git":
                continue
            rel = f"{prefix}/{child.name}" if prefix else child.name
            path = Path(child.path)
            info = child.stat(follow_symlinks=False)
            if stat.S_ISLNK(info.st_mode):
                if not dereference:
                    if not push:
                        continue
                    if allowed is None or unfiltered or rel in allowed:
                        symlinks.append(rel)
                    continue
                if allowed is not None and not unfiltered and rel not in allowed:
                    continue
                target, is_dir, key = _resolve_symlink(path, rel, ancestors)
                if is_dir:
                    entries.append((rel, target, True))
                    walk(target, rel, ancestors | {key}, True)
                else:
                    entries.append((rel, target, False))
            elif stat.S_ISDIR(info.st_mode):
                key = (info.st_dev, info.st_ino)
                if dereference:
                    if key in ancestors:
                        raise ValueError(f"symlink cycle: {rel}")
                    if allowed is None or unfiltered:
                        entries.append((rel, path, True))
                    walk(path, rel, ancestors | {key}, unfiltered)
                else:
                    if allowed is None:
                        entries.append((rel, path, True))
                    walk(path, rel, ancestors, False)
            elif stat.S_ISREG(info.st_mode):
                if allowed is not None and not unfiltered and rel not in allowed:
                    continue
                entries.append((rel, path, False))
            elif dereference:
                raise ValueError(f"special file: {rel}")

    walk(root, "", {root_key}, False)
    if symlinks:
        names = ", ".join(sorted(set(symlinks)))
        raise ValueError(
            f"refusing to push symlinks without dereferencing: {names}"
        )
    return entries


def send(root, push, dereference=False):
    entries = _send_plan(root, push, dereference)
    with tarfile.open(fileobj=sys.stdout.buffer, mode="w|", dereference=True) as tar:
        for arcname, path, is_dir in entries:
            entry = tar.gettarinfo(str(path), arcname)
            if is_dir:
                tar.addfile(entry)
            else:
                entry.pax_headers["dock.digest"] = digest(path)
                with path.open("rb") as src:
                    tar.addfile(entry, src)


def digest(path):
    if not path.exists() or not path.is_file():
        return None
    h = hashlib.sha256()
    with path.open("rb") as src:
        for block in iter(lambda: src.read(1024 * 1024), b""):
            h.update(block)
    return f"{path.stat().st_mode & 0o777}:{h.hexdigest()}"


def sync(root, cache, pending):
    allowed = selected(root)
    if allowed is None:
        raise ValueError("automatic sync requires a Git worktree")
    previous = json.loads(cache.read_text()) if cache.exists() else {}
    current = {}
    with tarfile.open(fileobj=sys.stdout.buffer, mode="w|", dereference=True) as tar:
        tar.add(root, arcname=".", recursive=False)
        for name in sorted(allowed | previous.keys()):
            rel = Path(name)
            path = root / rel
            if rel.is_absolute() or ".." in rel.parts or ".git" in rel.parts:
                raise ValueError("invalid worktree path")
            if name in allowed and path.resolve() == path and path.is_file():
                current[name] = digest(path)
            if previous.get(name) == current.get(name):
                continue
            entry = tar.gettarinfo(str(path), name) if name in current else tarfile.TarInfo(name)
            entry.pax_headers["dock.old"] = previous.get(name, "-")
            entry.pax_headers["dock.new"] = current.get(name, "-")
            if name in current:
                with path.open("rb") as src:
                    tar.addfile(entry, src)
            else:
                tar.addfile(entry)
    pending.write_text(json.dumps(current))


def receive(root, merge=False):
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
            if merge:
                actual = digest(target) or "-"
                wanted = entry.pax_headers["dock.new"]
                if actual == wanted:
                    continue
                if actual != entry.pax_headers["dock.old"]:
                    raise ValueError(f"remote changes conflict with local edits: {rel}")
                if wanted == "-":
                    target.unlink()
                    continue
            else:
                expected = entry.pax_headers.get("dock.digest")
                if expected is None:
                    raise ValueError(f"missing checksum: {rel}")
            target.parent.mkdir(parents=True, exist_ok=True)
            with tempfile.NamedTemporaryFile(dir=target.parent, delete=False) as out:
                try:
                    src = tar.extractfile(entry)
                    if src is None:
                        raise ValueError(f"cannot read archive entry: {rel}")
                    with src:
                        shutil.copyfileobj(src, out)
                    out.flush()
                    os.fchmod(out.fileno(), entry.mode & 0o777)
                    actual = digest(Path(out.name))
                    if merge:
                        if actual != wanted:
                            raise ValueError(f"file changed during sync: {rel}")
                    elif actual != expected:
                        raise ValueError(f"checksum mismatch: {rel}")
                    os.replace(out.name, target)
                finally:
                    Path(out.name).unlink(missing_ok=True)


try:
    mode, name = sys.argv[1:3]
    if mode == "sync":
        sync(Path(name), Path(sys.argv[3]), Path(sys.argv[4]))
    elif mode == "receive":
        receive(Path(name))
    elif mode == "merge":
        receive(Path(name), merge=True)
    elif mode == "push":
        send(Path(name), True)
    elif mode == "push-deref":
        send(Path(name), True, dereference=True)
    elif mode == "pull":
        send(Path(name), False)
    else:
        raise ValueError(f"unknown transfer mode: {mode}")
except (EOFError, OSError, ValueError, tarfile.TarError, subprocess.CalledProcessError) as error:
    sys.exit(f"dock transfer: {error}")
