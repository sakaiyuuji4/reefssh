"""Run with python -IB tests/safe_save_test.py -v. No server or privileges needed."""

import ctypes
import errno
import hashlib
import importlib.util
import io
import os
from pathlib import Path
import stat
import sys
import tempfile
from contextlib import ExitStack, nullcontext
from types import SimpleNamespace
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
MODULE = importlib.util.spec_from_file_location("publish", ROOT / "src/files/publish.py")
publish = importlib.util.module_from_spec(MODULE)
MODULE.loader.exec_module(publish)

NAME = "测试 file.conf".encode()
STEM = ".reefssh-" + "a" * 32
PART = (STEM + ".part").encode()
BACKUP = (STEM + ".bak").encode()
OLD = b"head\r\nold\r\ntail"
NEW = b"head\r\nreplacement\r\ntail"
OTHER = b"head\r\nxyz\r\ntail"


def edit(data=OLD, offset=6, remove=3, incoming=b"replacement"):
    return dict(stem=STEM, size=len(data), offset=offset, remove=remove, length=len(incoming),
                expected=hashlib.sha256(data[offset:offset+remove]).hexdigest(),
                digest=hashlib.sha256(incoming).hexdigest())


class BuildTests(unittest.TestCase):
    def test_splice_and_hash_original_across_blocks(self):
        block = b"x" * publish.BLOCK
        data = block + OLD + block
        for offset, remove, incoming in [
            (len(block) + 6, 3, b"new"),
            (len(block) + 6, 3, block + b"more"),
            (0, len(data), b""),
            (len(data), 0, b"\n"),
        ]:
            with self.subTest(offset=offset, remove=remove, length=len(incoming)):
                with tempfile.TemporaryFile(dir=ROOT / "tests") as out:
                    digest = publish.build(io.BytesIO(data), io.BytesIO(incoming), out,
                                           edit(data, offset, remove, incoming))
                    self.assertEqual(digest, hashlib.sha256(data).digest())
                    out.seek(0)
                    self.assertEqual(out.read(), data[:offset] + incoming + data[offset+remove:])

    def test_unexpected_lengths_and_same_size_edits(self):
        for data, incoming in [
            (OLD[:-1], b"replacement"), (OLD + b"!", b"replacement"),
            (OTHER, b"replacement"), (OLD, b"replacemenT"),
            (OLD, b"replacemen"), (OLD, b"replacement!"),
        ]:
            with self.subTest(data=data, incoming=incoming), self.assertRaises(publish.Conflict):
                publish.build(io.BytesIO(data), io.BytesIO(incoming), io.BytesIO(), edit())

    def test_short_write_and_write_failure(self):
        class FaultyFile(io.BytesIO):
            def write(self, data):
                if self.tell() and fail:
                    raise OSError(errno.ENOSPC, "out of space")
                return super().write(data if not self.tell() else data[:-1])

        for fail, error in [(False, publish.Conflict), (True, OSError)]:
            old = io.BytesIO(OLD)
            with self.subTest(fail=fail), self.assertRaises(error):
                publish.build(old, io.BytesIO(b"replacement"), FaultyFile(), edit())
            self.assertEqual(old.getvalue(), OLD)


class CommitContract:
    """Exercise production commit(), including its two client acknowledgements."""

    def setUp(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        self.initialize(stack)
        self.put(NAME, OLD)
        self.put(PART, b"replacement")
        info = self.metadata(NAME)
        self.spec = dict(edit(), path=self.target, uid=info.st_uid, gid=info.st_gid,
                         mode=info.st_mode, mtime=info.st_mtime_ns // 1_000_000_000)
        self.events = []
        stack.enter_context(patch.object(publish, "message", self.events.append))

    def commit(self, replies=(b"commit\n", b"finish\n"), before_exchange=None):
        swap = publish.exchange

        def inject(*args):
            nonlocal before_exchange
            if before_exchange:
                once, before_exchange = before_exchange, None
                once()
            return swap(*args)

        with ExitStack() as stack:
            stack.enter_context(patch.object(publish, "next_line", side_effect=replies))
            stack.enter_context(patch.object(publish, "exchange", inject))
            publish.commit(self.spec, stack)

    def test_success_removes_backup_only_after_confirmation(self):
        def replies():
            self.assertEqual(self.read(NAME), OLD)
            yield b"commit\n"
            self.assertEqual(self.read(NAME), NEW)
            self.assertEqual(self.read(BACKUP), OLD)
            yield b"finish\n"

        self.commit(replies())
        self.assertEqual(self.read(NAME), NEW)
        self.assertIsNone(self.read(BACKUP))
        self.assertEqual(self.events, [b"P", b"X", b"S"])
        self.assertEqual(self.metadata(NAME).st_mode, self.spec["mode"])

    def test_same_length_change_before_open(self):
        self.put(NAME, OTHER)
        with self.assertRaises(publish.Conflict):
            self.commit()
        self.assertEqual(self.read(NAME), OTHER)
        self.assertIsNone(self.read(BACKUP))
        self.assertEqual(self.events, [])

    def test_replaced_before_commit(self):
        def replies():
            self.put(NAME, OTHER, replace=True)
            yield b"commit\n"

        with self.assertRaises(publish.Conflict):
            self.commit(replies())
        self.assertEqual(self.read(NAME), OTHER)
        self.assertIsNone(self.read(BACKUP))
        self.assertEqual(self.events, [b"P"])

    def test_last_moment_append_survives(self):
        with self.assertRaises(publish.Conflict):
            self.commit(before_exchange=lambda: self.put(NAME, OLD + b"\nconcurrent"))
        self.assertEqual(self.read(NAME), OLD + b"\nconcurrent")
        self.assertEqual(self.events, [b"P"])

    def test_last_moment_equal_size_equal_mtime_write_survives(self):
        with self.assertRaises(publish.Conflict):
            self.commit(before_exchange=lambda: self.put(NAME, OTHER))
        self.assertEqual(self.read(NAME), OTHER)
        self.assertEqual(self.events, [b"P"])

    def test_last_moment_inode_replacement_survives(self):
        with self.assertRaises(publish.Conflict):
            self.commit(before_exchange=lambda: self.put(NAME, OTHER, replace=True))
        self.assertEqual(self.read(NAME), OTHER)
        self.assertEqual(self.events, [b"P"])

    def test_disconnect_before_exchange_keeps_original(self):
        with self.assertRaises(publish.Conflict):
            self.commit([b""])
        self.assertEqual(self.read(NAME), OLD)
        self.assertIsNone(self.read(BACKUP))
        self.assertEqual(self.events, [b"P"])

    def test_disconnect_after_exchange_keeps_both_versions(self):
        with self.assertRaises(publish.Conflict):
            self.commit([b"commit\n", b""])
        self.assertEqual(self.read(NAME), NEW)
        self.assertEqual(self.read(BACKUP), OLD)
        self.assertEqual(self.events, [b"P", b"X"])

    def test_race_after_exchange_blocks_cleanup(self):
        def replies():
            yield b"commit\n"
            self.put(NAME, b"another writer", replace=True)
            yield b"finish\n"

        with self.assertRaises(publish.Conflict):
            self.commit(replies())
        self.assertEqual(self.read(NAME), b"another writer")
        self.assertEqual(self.read(BACKUP), OLD)
        self.assertEqual(self.events, [b"P", b"X"])

    def test_failed_sync_does_not_publish(self):
        with patch.object(publish.os, "fsync", side_effect=OSError(errno.ENOSPC, "out of space")):
            with self.assertRaises(OSError) as raised:
                self.commit()
            self.assertEqual(raised.exception.errno, errno.ENOSPC)
        self.assertEqual(self.read(NAME), OLD)
        self.assertIsNone(self.read(BACKUP))
        self.assertEqual(self.events, [])

    def test_directory_sync_failure_after_exchange_keeps_backup(self):
        error = OSError(errno.EIO, "sync failed")
        with patch.object(publish, "sync_parent", side_effect=[None, error]):
            with self.assertRaises(OSError):
                self.commit()
        self.assertEqual(self.read(NAME), NEW)
        self.assertEqual(self.read(BACKUP), OLD)
        self.assertEqual(self.events, [b"P"])

    def test_writer_keeps_old_handle_across_exchange(self):
        busy = BlockingIOError(errno.EAGAIN, "busy")
        with patch.object(publish, "check_idle", side_effect=[None, busy]):
            with self.assertRaises(publish.Conflict):
                self.commit()
        self.assertEqual(self.read(NAME), OLD)
        self.assertEqual(self.events, [b"P"])


class Node(io.BytesIO):
    """Open handles follow inodes, even when the name mapping changes."""

    def fileno(self):
        return self

    def info(self):
        return SimpleNamespace(st_dev=1, st_ino=id(self), st_nlink=1, st_mode=stat.S_IFREG | 0o600,
                               st_uid=1, st_gid=1, st_size=len(self.getvalue()),
                               st_mtime_ns=1_000_000_000, st_ctime_ns=1_000_000_000)


class PortableCommitTests(CommitContract, unittest.TestCase):
    """Model Linux-only syscalls on Windows. No save logic is reimplemented."""

    def initialize(self, stack):
        self.nodes = {}
        self.target = "/" + NAME.decode()
        fake_os = SimpleNamespace(
            O_NOFOLLOW=0, O_NONBLOCK=0, O_RDWR=os.O_RDWR, O_RDONLY=os.O_RDONLY,
            O_EXCL=os.O_EXCL, O_CREAT=os.O_CREAT, path=os.path, open=self.open_file,
            fdopen=lambda node, mode: nullcontext(node), stat=self.metadata, fstat=Node.info,
            close=lambda directory: None, geteuid=lambda: 1, fsync=lambda node: None,
            fchmod=lambda node, mode: None, listxattr=lambda node: [],
            unlink=lambda name, dir_fd: self.nodes.pop(name),
        )
        locks = SimpleNamespace(flock=lambda node, flags: None, LOCK_EX=2, LOCK_NB=4)
        stack.enter_context(patch.dict(sys.modules, fcntl=locks))
        stack.enter_context(patch.object(publish, "os", fake_os))
        stack.enter_context(patch.object(publish, "open_parent", return_value=(0, NAME)))
        stack.enter_context(patch.object(publish, "sync_parent"))
        stack.enter_context(patch.object(publish, "check_idle"))
        stack.enter_context(patch.object(publish, "exchange", self.swap))

    def open_file(self, name, flags, mode, dir_fd):
        if flags & os.O_CREAT:
            if flags & os.O_EXCL and name in self.nodes:
                raise FileExistsError()
            self.nodes[name] = Node()
        return self.nodes[name]

    def swap(self, directory, left, right):
        self.nodes[left], self.nodes[right] = self.nodes[right], self.nodes[left]

    def read(self, name):
        return self.nodes[name].getvalue() if name in self.nodes else None

    def metadata(self, name, **kwargs):
        return self.nodes[name].info()

    def put(self, name, data, replace=False):
        if replace or name not in self.nodes:
            self.nodes[name] = Node(data)
        else:
            node = self.nodes[name]
            node.seek(0)
            node.write(data)
            node.truncate()


@unittest.skipUnless(sys.platform.startswith("linux") and hasattr(ctypes.CDLL(None), "renameat2"),
                     "requires Linux with libc renameat2")
class LinuxCommitTests(CommitContract, unittest.TestCase):
    """Use real files, metadata, locking and RENAME_EXCHANGE under a private directory."""

    def initialize(self, stack):
        self.root = Path(stack.enter_context(tempfile.TemporaryDirectory(dir=ROOT / "tests")))
        self.target = str(self.root / NAME.decode())

    def test_live_writer_prevents_exchange(self):
        with open(self.target, "ab") as writer:
            with self.assertRaises(BlockingIOError):
                self.commit()
            writer.write(b"more")
        self.assertEqual(self.read(NAME), OLD + b"more")
        self.assertIsNone(self.read(BACKUP))
        self.assertEqual(self.events, [b"P"])

    def read(self, name):
        path = self.root / name.decode()
        return path.read_bytes() if path.exists() else None

    def metadata(self, name):
        return (self.root / name.decode()).stat()

    def put(self, name, data, replace=False):
        path = self.root / name.decode()
        mtime = path.stat().st_mtime_ns if path.exists() else None
        source = self.root / "new-inode" if replace else path
        source.write_bytes(data)
        source.chmod(0o640 if name == NAME else 0o600)
        if mtime is not None:
            os.utime(source, ns=(mtime, mtime))
        if replace:
            source.replace(path)


if __name__ == "__main__":
    unittest.main()
