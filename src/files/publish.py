"""Fixed Linux SSH helper. stdin carries a JSON header and two acknowledgements."""
import ctypes
import errno
import hashlib
import json
import os
import re
import signal
import stat
import sys
import time
from contextlib import ExitStack

BLOCK = 256 * 1024


class Conflict(Exception):
    pass


def require(condition):
    if not condition:
        raise Conflict()


def message(value):
    sys.stdout.buffer.write(value)
    sys.stdout.buffer.flush()


def next_line():
    # Bound waits for a half-open transport, in particular while holding locks.
    signal.alarm(60)
    try:
        return sys.stdin.buffer.readline(65536)
    finally:
        signal.alarm(0)


def version(info):
    # An exchange updates ctime, but does not modify the inode's payload.
    return (info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_mode,
            info.st_uid, info.st_gid, info.st_nlink)


def copy_exact(source, count, digest, dest=None, extra=None):
    last = time.monotonic()
    while count:
        block = source.read(min(count, BLOCK))
        require(block)
        digest.update(block)
        if extra is not None:
            extra.update(block)
        if dest is not None:
            require(dest.write(block) == len(block))
        count -= len(block)
        if time.monotonic() - last >= 2:
            message(b".")
            last = time.monotonic()


def build(old, patch, out, spec):
    before, removed = spec["offset"], spec["remove"]
    tail = spec["size"] - before - removed
    require(min(before, removed, tail, spec["length"]) >= 0)
    old_hash = hashlib.sha256()
    copy_exact(old, before, old_hash, out)
    selected = hashlib.sha256()
    copy_exact(old, removed, selected, extra=old_hash)
    require(selected.hexdigest() == spec["expected"])
    incoming = hashlib.sha256()
    copy_exact(patch, spec["length"], incoming, out)
    require(not patch.read(1) and incoming.hexdigest() == spec["digest"])
    copy_exact(old, tail, old_hash, out)
    require(not old.read(1))
    out.flush()
    os.fsync(out.fileno())
    return old_hash.digest()


def exchange(directory, left, right):
    libc = ctypes.CDLL(None, use_errno=True)
    if not hasattr(libc, "renameat2"):
        raise OSError(errno.ENOSYS, "renameat2")
    rename = libc.renameat2
    rename.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p, ctypes.c_uint]
    if rename(directory, left, directory, right, 2) != 0:  # RENAME_EXCHANGE
        raise OSError(ctypes.get_errno(), "renameat2")


def open_parent(path):
    # Pin each directory without following a path that was retargeted to a link.
    flags = os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_PATH
    parts = path.split(b"/")
    require(parts[0] == b"" and all(p not in (b"", b".", b"..") for p in parts[1:]))
    directory = os.open(b"/", flags)
    try:
        for part in parts[1:-1]:
            child = os.open(part, flags, dir_fd=directory)
            os.close(directory)
            directory = child
        return directory, parts[-1]
    except BaseException:
        os.close(directory)
        raise


def check_idle(fd):
    # A non-cooperating log writer can keep writing to an unlinked inode.
    # Probe for existing handles without holding a lease across network I/O.
    import fcntl
    if not hasattr(fcntl, "F_SETLEASE"):
        raise OSError(errno.ENOSYS, "F_SETLEASE")
    fcntl.fcntl(fd, fcntl.F_SETLEASE, fcntl.F_WRLCK)
    fcntl.fcntl(fd, fcntl.F_SETLEASE, fcntl.F_UNLCK)


def sync_parent(directory):
    fd = os.open(b".", os.O_DIRECTORY | os.O_RDONLY, dir_fd=directory)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def commit(spec, stack):
    import fcntl
    require(re.fullmatch(r"\.reefssh-[0-9a-f]{32}", spec["stem"]))
    directory, name = open_parent(spec["path"].encode("utf8"))
    stack.callback(os.close, directory)
    part = (spec["stem"] + ".part").encode("ascii")
    backup = (spec["stem"] + ".bak").encode("ascii")
    require(name not in (part, backup))

    def inspect(entry):
        return os.stat(entry, dir_fd=directory, follow_symlinks=False)

    def open_file(entry, flags, mode):
        fd = os.open(entry, flags | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600, dir_fd=directory)
        return stack.enter_context(os.fdopen(fd, mode))

    old = open_file(name, os.O_RDWR, "r+b")
    fcntl.flock(old, fcntl.LOCK_EX | fcntl.LOCK_NB)
    a = os.fstat(old.fileno())
    require(stat.S_ISREG(a.st_mode))
    if a.st_nlink != 1 or a.st_mode & 0o7000:
        raise PermissionError()
    require((a.st_size, a.st_mode, a.st_uid, a.st_gid, a.st_mtime_ns // 1000000000) ==
            tuple(spec[k] for k in ("size", "mode", "uid", "gid", "mtime")))
    patch = open_file(part, os.O_RDONLY, "rb")
    p = os.fstat(patch.fileno())
    require(stat.S_ISREG(p.st_mode) and p.st_uid == os.geteuid() and p.st_nlink == 1
            and p.st_size == spec["length"] and not p.st_mode & 0o077)
    out = open_file(backup, os.O_RDWR | os.O_EXCL | os.O_CREAT, "r+b")
    swapped = False
    try:
        fcntl.flock(out, fcntl.LOCK_EX | fcntl.LOCK_NB)
        original_digest = build(old, patch, out, spec)
        b = os.fstat(out.fileno())
        if (b.st_uid, b.st_gid) != (a.st_uid, a.st_gid):
            os.fchown(out.fileno(), a.st_uid, a.st_gid)
        os.fchmod(out.fileno(), stat.S_IMODE(a.st_mode))
        os.fsync(out.fileno())
        b = os.fstat(out.fileno())
        if (b.st_mode, b.st_uid, b.st_gid) != (a.st_mode, a.st_uid, a.st_gid):
            raise PermissionError()
        # Never silently discard ACLs, capabilities, or user metadata.
        if set(os.listxattr(old.fileno())) != set(os.listxattr(out.fileno())):
            raise PermissionError()
        for attr in os.listxattr(old.fileno()):
            if os.getxattr(old.fileno(), attr) != os.getxattr(out.fileno(), attr):
                raise PermissionError()
        message(b"P")
        require(next_line() == b"commit\n")
        check_idle(old.fileno())
        sync_parent(directory)
        for entry, expected in ((backup, b), (name, a)):
            current = inspect(entry)
            require(version(current) == version(expected) and current.st_ctime_ns == expected.st_ctime_ns)
        exchange(directory, name, backup)
        swapped = True
        # Another writer can win the last instant before exchange. Inspect the
        # displaced inode, not just our own new bytes. Never delete a contender.
        fresh, displaced = inspect(name), inspect(backup)
        old.seek(0)
        actual = hashlib.sha256()
        idle = True
        try:
            check_idle(old.fileno())
        except OSError:
            idle = False
        if idle and version(displaced) == version(a):
            copy_exact(old, a.st_size, actual)
        if not idle or version(displaced) != version(a) or actual.digest() != original_digest:
            if (version(fresh) == version(b) and stat.S_ISREG(displaced.st_mode)
                    and version(inspect(backup)) == version(displaced)
                    and version(inspect(name)) == version(b)):
                exchange(directory, name, backup)
                sync_parent(directory)
            raise Conflict()
        require(version(fresh) == version(b))
        sync_parent(directory)
        message(b"X")
        require(next_line() == b"finish\n")
        for entry, expected in ((name, fresh), (backup, displaced)):
            current = inspect(entry)
            require(version(current) == version(expected) and current.st_ctime_ns == expected.st_ctime_ns)
        os.unlink(backup, dir_fd=directory)
        sync_parent(directory)
        message(b"S")
    finally:
        if not swapped and os.path.samestat(inspect(backup), os.fstat(out.fileno())):
            os.unlink(backup, dir_fd=directory)


def main():
    if not sys.platform.startswith("linux") or not hasattr(ctypes.CDLL(None), "renameat2"):
        message(b"U")
        return
    def expired(*_):
        raise TimeoutError()
    signal.signal(signal.SIGALRM, expired)
    signal.signal(signal.SIGIO, signal.SIG_IGN)
    message(b"R")
    try:
        with ExitStack() as stack:
            # A large patch can take minutes to arrive over SFTP. No resources
            # are locked before the client submits the complete header.
            commit(json.loads(sys.stdin.buffer.readline(65536).decode("utf8")), stack)
    except BlockingIOError:
        message(b"B")
    except (Conflict, FileNotFoundError, FileExistsError):
        message(b"C")
    except PermissionError:
        message(b"D")
    except OSError as e:
        message(b"U" if e.errno in (errno.ENOSYS, errno.EOPNOTSUPP, errno.EINVAL) else b"E")


if __name__ == "__main__":
    main()
