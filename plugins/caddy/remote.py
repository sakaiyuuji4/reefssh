"""ReefSSH remote helper. Invoked on stdin with one base64-encoded request."""
import base64
from contextlib import contextmanager
import fnmatch
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import stat
import subprocess
import sys

if os.name == "posix":
    import fcntl


ROOT = Path("/etc/caddy")
MAIN = "Caddyfile"
SERVICE_PATH = "/usr/sbin:/usr/bin:/usr/local/sbin:/usr/local/bin"
SITE_IMPORTS = (
    ("reefssh.d", "*.caddy"), ("conf.d", "*.caddy"), ("sites-enabled", "*"),
    ("conf.d", "*.conf"), ("conf.d", "*"), ("sites", "*.caddy"),
)
FILE_LIMIT = 512 * 1024
OUTPUT_LIMIT = 4 * 1024 * 1024
SAFE_OPEN = getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_BINARY", 0)
PRIVATE_PATH = re.compile(
    r"(^|[-_.])(passwd|htpasswd|password|secrets?|tokens?|credentials?|auth|privkey|private|keys?|pem|certs?|tls|ssl)([-_.]|$)",
    re.I,
)
PRIVATE_TEXT = re.compile(
    r"-----BEGIN |passw(?:or)?d|passphrase|secret|credentials?|token(?!s\b)|access[_-]?key|api[_-]?key|"
    r"authorization|basic_?auth|auth_basic|private[_-]?key|cookie|bearer\s|://[^\s/]+@|"
    r"^\s*(?:dns|api_key|tls\s+\{|set\s+\$\w+\s+['\"][^$])",
    re.I | re.M,
)


class Rejected(Exception):
    pass


def require(condition, message):
    if not condition:
        raise Rejected(message)


def hostname(value, ipv4=False):
    require(isinstance(value, str) and 0 < len(value) <= 253 and value.isascii(), "请输入 ASCII 主机名")
    if re.fullmatch(r"[0-9.]+", value):
        require(ipv4, "请填写站点域名")
        try:
            require(str(ipaddress.IPv4Address(value)) == value, "上游 IPv4 地址无效")
        except ValueError:
            raise Rejected("上游 IPv4 地址无效")
    else:
        for part in value.split("."):
            require(re.fullmatch(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?", part), "主机名格式无效")
    return value.lower()


def site(cmd):
    domain = hostname(cmd.get("domain"))
    port = cmd.get("port")
    require(type(port) is int and 1 <= port <= 65535, "监听端口应在 1 到 65535 之间")
    upstream = cmd.get("upstream")
    require(isinstance(upstream, str) and upstream.count(":") == 1, "上游应填写主机名或 IPv4 地址和端口")
    host, number = upstream.split(":")
    require(re.fullmatch(r"[1-9][0-9]{0,4}", number) and int(number) <= 65535, "上游端口无效")
    upstream = hostname(host, True) + ":" + number
    content = "http://%s:%d {\n    reverse_proxy http://%s\n}\n" % (domain, port, upstream)
    slug = domain if len(domain) < 190 else hashlib.sha256(domain.encode()).hexdigest()
    return "reefssh-%s-%d" % (slug, port), content


def allowed(root, path, directory=False):
    try:
        parts = path.relative_to(root).parts
    except ValueError:
        return False
    for part in parts:
        if not re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.-]*", part) or PRIVATE_PATH.search(part):
            return False
    if directory:
        return True
    return (
        path.name in ("Caddyfile", "mime.types", "proxy_params", "fastcgi_params", "uwsgi_params")
        or path.suffix.lower() in (".conf", ".caddy", ".caddyfile")
        or path.parent.name in ("sites-available", "sites-enabled")
        and (not path.suffix or path.suffix[1:].isalpha() and path.suffix.lower() not in (
            ".crt", ".cer", ".pfx", ".der", ".pem", ".key", ".env", ".bak", ".old", ".log", ".db"
        ))
    )


def identity(st):
    return st.st_dev, st.st_ino


def read_config(root, path):
    # Both the include name and the resolved file must stay within the
    # service tree. Allow conventional sites-enabled -> sites-available links.
    if not allowed(root, path):
        return None
    real = path.resolve()
    if not allowed(root, real):
        return None
    try:
        before = real.lstat()
    except FileNotFoundError:
        return None
    if not stat.S_ISREG(before.st_mode) or before.st_nlink != 1:
        return None
    with os.fdopen(os.open(real, os.O_RDONLY | SAFE_OPEN), "rb") as f:
        opened = os.fstat(f.fileno())
        require(identity(before) == identity(opened) and opened.st_nlink == 1, "配置文件已变化")
        raw = f.read(FILE_LIMIT + 1)
    require(len(raw) <= FILE_LIMIT, "单份配置不能超过 512 KiB")
    require(b"\0" not in raw, "配置文件不是文本")
    return raw.decode("utf-8")


def caddy_imports(content, scope):
    for line in content.splitlines():
        words = line.partition("#")[0].split()
        if not words:
            continue
        if words[0] == "}":
            scope = scope[:-1]
        if words[0] == "import" and len(words) > 1:
            words = shlex.split(line, comments=True)
            yield words[1], scope
        if words[-1] == "{":
            scope += ("block",)


class Config:
    def __init__(self):
        self.root = ROOT
        self.main = self.root / MAIN
        require(self.root.resolve() == self.root and self.main.resolve() == self.main,
                "配置根目录或主配置是链接，请手动管理")
        self.files = {}
        self.locations = []
        self.bytes = self.entries = self.patterns = 0
        self.visit(self.main, (), 0)
        require(self.main in self.files, "找不到可读取的常规主配置文件")

    def visit(self, path, scope, depth):
        if path in self.files:
            return
        require(depth <= 12 and len(self.files) < 128, "配置引用过深或文件过多")
        text = read_config(self.root, path)
        if text is None:
            return
        self.bytes += len(text.encode())
        require(self.bytes <= 3 * 1024 * 1024, "配置总大小超过 3 MiB")
        self.files[path] = text
        for value, context in caddy_imports(text, scope):
            self.patterns += 1
            require(self.patterns <= 512, "配置引用数量过多")
            if len(value) > 1024 or "$" in value or ".." in Path(value).parts:
                continue
            target = path.parent / value
            parent = target.parent
            if not allowed(self.root, parent, True) or not allowed(self.root, parent.resolve(), True):
                continue
            pattern = target.name
            if not context and parent.parent == self.root and (parent.name, pattern) in SITE_IMPORTS:
                if parent.resolve() == parent:
                    rank = SITE_IMPORTS.index((parent.name, pattern))
                    self.locations.append((rank, parent, ".conf" if pattern == "*.conf" else ".caddy"))
            if not any(char in pattern for char in "*?["):
                self.visit(target, context, depth + 1)
                continue
            if not parent.is_dir():
                continue
            matches = []
            with os.scandir(parent) as entries:
                for entry in entries:
                    self.entries += 1
                    require(self.entries <= 8192, "配置目录条目过多")
                    if fnmatch.fnmatchcase(entry.name, pattern):
                        matches.append(parent / entry.name)
            for match in sorted(matches):
                self.visit(match, context, depth + 1)

    def listing(self):
        return [
            {"name": str(path), "main": path == self.main,
             "content": "已隐藏可能含有凭据的配置，请在服务器上查看。" if PRIVATE_TEXT.search(text) else text}
            for path, text in self.files.items()
        ]

    def plan(self, cmd):
        slug, content = site(cmd)
        append = hint = ""
        if self.locations:
            _, directory, extension = min(self.locations)
        else:
            directory = self.root / "reefssh.d"
            extension = ".caddy"
            require(directory.resolve() == directory, "配置目录不能是链接")
            if directory.exists():
                with os.scandir(directory) as entries:
                    require(next(entries, None) is None, "reefssh.d 已有内容，请先手动核对并配置 import")
            append = "\nimport reefssh.d/*.caddy\n"
            hint = "将在主配置末尾追加 import reefssh.d/*.caddy。此目录下所有 .caddy 文件都会参与加载，请确认目录权限。"
        target = directory / (slug + extension)
        require(not os.path.lexists(target), "目标配置已存在，不能覆盖")
        digest = hashlib.sha256()
        for path, text in self.files.items():
            digest.update(str(path).encode() + b"\0" + text.encode() + b"\0")
        digest.update(str(target).encode() + b"\0" + content.encode() + b"\0" + append.encode())
        return {"name": str(target), "content": content, "hint": hint, "token": digest.hexdigest()}, append


def invoke(config, action):
    binary = shutil.which("caddy", path=SERVICE_PATH)
    require(binary, "当前服务器未检测到Caddy")
    result = subprocess.run(
        [binary, action, "--config", str(config.main), "--adapter", "caddyfile"],
        cwd=config.root, stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=12, check=False,
    )
    require(result.returncode == 0, "配置校验失败，请检查配置和权限" if action == "validate"
            else "重载失败，请检查服务状态和权限")


def unchanged(fd, path, expected):
    try:
        current = path.lstat()
    except FileNotFoundError:
        return False
    if current.st_nlink != 1 or identity(current) != identity(os.fstat(fd)):
        return False
    os.lseek(fd, 0, os.SEEK_SET)
    return os.read(fd, len(expected) + 1) == expected


def install(config, plan, append):
    target = Path(plan["name"])
    folder = target.parent
    content = plan["content"].encode()
    original = config.files[config.main].encode()
    extra = append.encode()
    fd = main_fd = created_dir = None
    written = added = 0
    try:
        if not folder.exists():
            folder.mkdir(mode=0o755)
            created_dir = identity(folder.lstat())
        require(folder.resolve() == folder and folder.is_dir(), "配置目录不可用或是链接")
        require(os.name == "nt" or not (folder.stat().st_mode & 0o002), "配置目录允许任意用户写入")
        if extra:
            main_fd = os.open(config.main, os.O_RDWR | os.O_APPEND | SAFE_OPEN)
            require(unchanged(main_fd, config.main, original), "主配置已变化，请重新预览")
        fd = os.open(target, os.O_RDWR | os.O_EXCL | os.O_CREAT | SAFE_OPEN, 0o644)
        written = os.write(fd, content)
        require(written == len(content), "配置写入不完整")
        os.fsync(fd)
        if extra:
            with os.scandir(folder) as entries:
                require(all(item.name == target.name for item in entries), "目录出现其他文件，请重新预览")
            require(unchanged(main_fd, config.main, original), "主配置已变化，请重新预览")
            added = os.write(main_fd, extra)
            require(added == len(extra), "主配置写入不完整")
            os.fsync(main_fd)
        invoke(config, "validate")
    except Exception:
        # Roll back only what this invocation wrote. An administrator may
        # have replaced or edited either file during validation.
        conflict = False
        if added:
            if unchanged(main_fd, config.main, original + extra[:added]):
                os.ftruncate(main_fd, len(original))
                os.fsync(main_fd)
            else:
                conflict = True
        if fd is not None:
            own = unchanged(fd, target, content[:written])
            os.close(fd)
            fd = None
            if own:
                target.unlink()
            else:
                conflict = True
        if created_dir and identity(folder.lstat()) == created_dir:
            try:
                folder.rmdir()
            except OSError:
                pass
        require(not conflict, "校验期间文件已被其他人修改，未回滚变化的文件，请立即检查配置")
        raise
    finally:
        for handle in (main_fd, fd):
            if handle is not None:
                os.close(handle)


@contextmanager
def lock_main():
    """Serialize reads, creates and reloads from concurrent SSH channels."""
    main = ROOT / MAIN
    require(ROOT.resolve() == ROOT and main.resolve() == main, "配置根目录或主配置是链接，请手动管理")
    try:
        mode = main.lstat().st_mode
    except FileNotFoundError:
        require(shutil.which("caddy", path=SERVICE_PATH), "当前服务器未检测到Caddy")
        raise Rejected("未找到 /etc/caddy/Caddyfile，请检查配置位置")
    except NotADirectoryError:
        raise Rejected("请检查 /etc/caddy 目录")
    require(stat.S_ISREG(mode), "Caddyfile 不是常规文件")
    with os.fdopen(os.open(main, os.O_RDONLY | SAFE_OPEN), "rb") as guard:
        if os.name == "posix":
            try:
                fcntl.flock(guard.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise Rejected("已有配置操作正在进行，请稍后重试")
        yield


def handle(cmd):
    require(isinstance(cmd, dict) and cmd.get("tool") == "caddy", "未知代理服务")
    action = cmd.get("action")
    require(action in ("list", "preview", "create", "validate", "reload"), "未知代理操作")
    with lock_main():
        return execute(Config(), action, cmd)


def execute(config, action, cmd):
    if action == "list":
        return config.listing()
    if action in ("preview", "create"):
        plan, append = config.plan(cmd)
        if action == "preview":
            return [plan]
        require(cmd.get("token") == plan["token"], "预览已失效，请重新预览后再创建")
        install(config, plan, append)
        return [{"message": "已写入并通过校验。请确认配置后手动重载。"}]
    invoke(config, "validate")
    if action == "reload":
        invoke(config, "reload")
        return [{"message": "配置已校验，重载命令执行成功。"}]
    return [{"message": "配置校验通过。"}]


def response(encoded):
    def encode(obj):
        return json.dumps(obj, ensure_ascii=False, separators=(",", ":")).encode("utf-8")

    try:
        require(len(encoded) <= 16384, "请求过长")
        cmd = json.loads(base64.b64decode(encoded, validate=True).decode("utf-8"))
        out = encode({"ok": True, "items": handle(cmd)})
        require(len(out) + 1 < OUTPUT_LIMIT, "输出超过 4 MiB，请在服务器上查看")
        return out
    except Rejected as exc:
        text = str(exc)
    except subprocess.TimeoutExpired:
        text = "命令超时，请检查服务器状态"
    except PermissionError:
        text = "权限不足，请检查当前账号的文件和服务权限"
    except FileExistsError:
        text = "目标已存在，不能覆盖"
    except Exception:
        text = "操作失败，请核对请求、配置格式和文件权限"
    return encode({"ok": False, "text": text})


if __name__ == "__main__":
    sys.stdout.buffer.write(response(sys.argv[1] if len(sys.argv) == 2 else "") + b"\n")
