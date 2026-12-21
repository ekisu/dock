#!/usr/bin/env python3
"""Safety tests for src/transfer.py using only the Python standard library."""

import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest


REPO = Path(__file__).resolve().parents[1]
HELPER = (REPO / "src" / "transfer.py").read_text()


def _tmp_root():
    candidates = [Path("/tmp/opencode"), Path.home() / ".cache", Path(tempfile.gettempdir())]
    for candidate in candidates:
        try:
            candidate.mkdir(parents=True, exist_ok=True)
        except OSError:
            continue
        resolved = candidate.resolve()
        if os.access(resolved, os.W_OK) and not any(
            (path / ".git").exists() for path in (resolved, *resolved.parents)
        ):
            return resolved
    return Path(tempfile.gettempdir())


TMP_ROOT = _tmp_root()


def helper_cmd(mode, *args):
    return [sys.executable, "-ISc", HELPER, mode, *map(str, args)]


def send_archive(mode, path):
    return subprocess.run(
        helper_cmd(mode, path),
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )


def receive_archive(archive, dest, mode="receive"):
    return subprocess.run(
        helper_cmd(mode, dest),
        input=archive,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )


def pipe(sender_args, receiver_args):
    sender = subprocess.Popen(
        helper_cmd(*sender_args),
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    receiver = subprocess.Popen(
        helper_cmd(*receiver_args),
        stdin=sender.stdout,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    sender.stdout.close()
    _, recv_err = receiver.communicate()
    _, send_err = sender.communicate()
    return (
        sender.returncode,
        receiver.returncode,
        send_err.decode(errors="replace"),
        recv_err.decode(errors="replace"),
    )


class TransferSafetyTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="dock-transfer-", dir=TMP_ROOT)
        self.tmp = Path(self._tmp.name)

    def tearDown(self):
        self._tmp.cleanup()

    def git(self, repo, *args):
        return subprocess.run(
            ["git", "-C", str(repo), *args],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=True,
            text=True,
        )

    def test_push_receive_roundtrip(self):
        src = self.tmp / "src"
        (src / "nested" / "deep").mkdir(parents=True)
        (src / "empty").mkdir()
        (src / "root.txt").write_bytes(b"root payload\n")
        (src / "nested" / "deep" / "data.bin").write_bytes(bytes(range(256)) * 4)
        tool = src / "run.sh"
        tool.write_text("#!/bin/sh\necho ok\n")
        tool.chmod(0o755)

        sent = send_archive("push", src)
        self.assertEqual(sent.returncode, 0, sent.stderr.decode())
        self.assertTrue(sent.stdout)

        dst = self.tmp / "dst"
        received = receive_archive(sent.stdout, dst)
        self.assertEqual(received.returncode, 0, received.stderr.decode())

        self.assertEqual((dst / "root.txt").read_bytes(), b"root payload\n")
        self.assertEqual(
            (dst / "nested" / "deep" / "data.bin").read_bytes(),
            bytes(range(256)) * 4,
        )
        self.assertEqual((dst / "run.sh").read_text(), "#!/bin/sh\necho ok\n")
        self.assertEqual(stat.S_IMODE((dst / "run.sh").stat().st_mode), 0o755)
        self.assertTrue((dst / "empty").is_dir())

    def test_receive_rejects_corruption_and_truncation(self):
        src = self.tmp / "src"
        src.mkdir()
        payload = (b"dock-payload-0123456789" * 500)
        (src / "file.bin").write_bytes(payload)

        sent = send_archive("push", src)
        self.assertEqual(sent.returncode, 0, sent.stderr.decode())
        archive = sent.stdout

        dst = self.tmp / "dst"
        dst.mkdir()
        original = b"local original content"
        (dst / "file.bin").write_bytes(original)

        offset = archive.find(payload[:64])
        self.assertNotEqual(offset, -1)

        corrupted = bytearray(archive)
        corrupted[offset + 7] ^= 0x5A
        bad = receive_archive(bytes(corrupted), dst)
        self.assertNotEqual(bad.returncode, 0)
        self.assertIn("checksum", bad.stderr.decode().lower())
        self.assertEqual((dst / "file.bin").read_bytes(), original)
        self.assertEqual([p.name for p in dst.iterdir()], ["file.bin"])

        truncated = archive[: offset + len(payload) // 2]
        cut = receive_archive(truncated, dst)
        self.assertNotEqual(cut.returncode, 0)
        self.assertEqual((dst / "file.bin").read_bytes(), original)

    def test_push_fails_on_selected_symlinks(self):
        src = self.tmp / "src"
        (src / "real-dir").mkdir(parents=True)
        (src / "regular.txt").write_text("ok")
        (src / "real-dir" / "inside.txt").write_text("inside")
        os.symlink("regular.txt", src / "file-link")
        os.symlink("real-dir", src / "dir-link")

        result = send_archive("push", src)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, b"")
        err = result.stderr.decode()
        self.assertIn("file-link", err)
        self.assertIn("dir-link", err)

    def test_push_respects_gitignore_for_symlinks(self):
        repo = self.tmp / "repo"
        repo.mkdir()
        self.git(repo, "init", "-q")
        (repo / ".gitignore").write_text("ignored-link\nignored-dir/\n")
        (repo / "regular.txt").write_text("regular")
        os.symlink("regular.txt", repo / "ignored-link")
        (repo / "ignored-dir").mkdir()
        os.symlink("../regular.txt", repo / "ignored-dir" / "nested-link")

        clean = send_archive("push", repo)
        self.assertEqual(clean.returncode, 0, clean.stderr.decode())
        dst = self.tmp / "dst-clean"
        received = receive_archive(clean.stdout, dst)
        self.assertEqual(received.returncode, 0, received.stderr.decode())
        self.assertEqual((dst / "regular.txt").read_text(), "regular")
        self.assertFalse((dst / "ignored-link").exists())
        self.assertFalse((dst / "ignored-dir").exists())

        os.symlink("regular.txt", repo / "selected-link")
        failing = send_archive("push", repo)
        self.assertNotEqual(failing.returncode, 0)
        err = failing.stderr.decode()
        self.assertIn("selected-link", err)
        self.assertNotIn("ignored-link", err)

    def test_push_deref_follows_file_and_directory_symlinks(self):
        outside = self.tmp / "outside"
        (outside / "engine" / "nested").mkdir(parents=True)
        (outside / "engine" / "main.py").write_text("print('engine')\n")
        (outside / "engine" / "nested" / "data.txt").write_text("data")
        (outside / "shared.txt").write_text("shared content")

        src = self.tmp / "src"
        src.mkdir()
        (src / "regular.txt").write_text("regular")
        os.symlink("../outside/shared.txt", src / "alias.txt")
        os.symlink("../outside/engine", src / "engine")

        dst = self.tmp / "dst"
        sent_rc, recv_rc, sent_err, recv_err = pipe(
            ("push-deref", src), ("receive", dst)
        )
        self.assertEqual(sent_rc, 0, sent_err)
        self.assertEqual(recv_rc, 0, recv_err)
        self.assertFalse((dst / "alias.txt").is_symlink())
        self.assertFalse((dst / "engine").is_symlink())
        self.assertEqual((dst / "alias.txt").read_text(), "shared content")
        self.assertEqual((dst / "engine" / "main.py").read_text(), "print('engine')\n")
        self.assertEqual((dst / "engine" / "nested" / "data.txt").read_text(), "data")

    def test_push_deref_worktree_tracked_directory_symlink(self):
        outside = self.tmp / "skill"
        (outside / "engine").mkdir(parents=True)
        (outside / "engine" / "core.py").write_text("core")
        repo = self.tmp / "repo"
        repo.mkdir()
        self.git(repo, "init", "-q")
        (repo / ".gitignore").write_text("ignored.txt\nbroken-ignored\n")
        (repo / "regular.txt").write_text("regular")
        (repo / "ignored.txt").write_text("ignored")
        os.symlink("../skill/engine", repo / "engine")
        os.symlink("no-such-target", repo / "broken-ignored")
        self.git(repo, "add", "engine")
        tracked = self.git(repo, "ls-files").stdout.splitlines()
        self.assertIn("engine", tracked)
        self.assertNotIn("engine/core.py", tracked)

        dst = self.tmp / "dst"
        sent_rc, recv_rc, sent_err, recv_err = pipe(
            ("push-deref", repo), ("receive", dst)
        )
        self.assertEqual(sent_rc, 0, sent_err)
        self.assertEqual(recv_rc, 0, recv_err)
        self.assertTrue((dst / "engine").is_dir())
        self.assertFalse((dst / "engine").is_symlink())
        self.assertEqual((dst / "engine" / "core.py").read_text(), "core")
        self.assertEqual((dst / "regular.txt").read_text(), "regular")
        self.assertFalse((dst / "ignored.txt").exists())
        self.assertFalse((dst / "broken-ignored").exists())
        self.assertFalse((dst / ".git").exists())

    def test_push_deref_rejects_cycles_broken_and_special(self):
        cycle = self.tmp / "cycle"
        (cycle / "dir").mkdir(parents=True)
        os.symlink("..", cycle / "dir" / "up")
        result = send_archive("push-deref", cycle)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, b"")
        self.assertIn("cycle", result.stderr.decode().lower())

        loop = self.tmp / "loop"
        loop.mkdir()
        os.symlink("b", loop / "a")
        os.symlink("a", loop / "b")
        result = send_archive("push-deref", loop)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("cycle", result.stderr.decode().lower())

        broken = self.tmp / "broken"
        broken.mkdir()
        os.symlink("missing-target", broken / "dangling")
        result = send_archive("push-deref", broken)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("broken symlink", result.stderr.decode().lower())
        self.assertIn("dangling", result.stderr.decode())

        if hasattr(os, "mkfifo"):
            special = self.tmp / "special"
            special.mkdir()
            os.mkfifo(special / "pipe")
            result = send_archive("push-deref", special)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("special", result.stderr.decode().lower())

    def test_pull_skips_symlinks_and_verifies_digest(self):
        remote = self.tmp / "remote"
        (remote / "sub").mkdir(parents=True)
        (remote / "file.txt").write_bytes(b"pulled bytes")
        (remote / "sub" / "nested.txt").write_bytes(b"nested")
        os.symlink("file.txt", remote / "link.txt")
        os.symlink("sub", remote / "dirlink")

        dst = self.tmp / "local"
        sent_rc, recv_rc, sent_err, recv_err = pipe(
            ("pull", remote), ("receive", dst)
        )
        self.assertEqual(sent_rc, 0, sent_err)
        self.assertEqual(recv_rc, 0, recv_err)
        self.assertEqual((dst / "file.txt").read_bytes(), b"pulled bytes")
        self.assertEqual((dst / "sub" / "nested.txt").read_bytes(), b"nested")
        self.assertFalse((dst / "link.txt").exists())
        self.assertFalse((dst / "dirlink").exists())

    def test_sync_merge_regression(self):
        repo = self.tmp / "repo"
        repo.mkdir()
        self.git(repo, "init", "-q")
        (repo / "a.txt").write_text("a v1")
        (repo / "b.txt").write_text("b v1")
        cache = self.tmp / "cache.json"
        pending = self.tmp / "pending.json"
        dst = self.tmp / "dst"

        sent_rc, recv_rc, sent_err, recv_err = pipe(
            ("sync", repo, cache, pending), ("merge", dst)
        )
        self.assertEqual(sent_rc, 0, sent_err)
        self.assertEqual(recv_rc, 0, recv_err)
        self.assertEqual((dst / "a.txt").read_text(), "a v1")
        self.assertEqual((dst / "b.txt").read_text(), "b v1")
        shutil.copyfile(pending, cache)

        (repo / "a.txt").write_text("a v2")
        (repo / "b.txt").unlink()
        (repo / "c.txt").write_text("c new")
        sent_rc, recv_rc, sent_err, recv_err = pipe(
            ("sync", repo, cache, pending), ("merge", dst)
        )
        self.assertEqual(sent_rc, 0, sent_err)
        self.assertEqual(recv_rc, 0, recv_err)
        self.assertEqual((dst / "a.txt").read_text(), "a v2")
        self.assertFalse((dst / "b.txt").exists())
        self.assertEqual((dst / "c.txt").read_text(), "c new")
        shutil.copyfile(pending, cache)

        (dst / "a.txt").write_text("remote edit")
        (repo / "a.txt").write_text("local edit")
        sent_rc, recv_rc, sent_err, recv_err = pipe(
            ("sync", repo, cache, pending), ("merge", dst)
        )
        self.assertNotEqual(recv_rc, 0)
        self.assertIn("conflict", recv_err.lower())
        self.assertEqual((dst / "a.txt").read_text(), "remote edit")


if __name__ == "__main__":
    unittest.main(verbosity=2)
