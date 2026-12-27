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
import stat
import subprocess
import sys

if os.name == "posix":
    import fcntl


ROOT = Path("/etc/nginx")
MAIN = "nginx.conf"
SITE_INCLUDES = (("conf.d", "*.conf"), ("reefssh.d", "*.conf"), ("sites-enabled", "*"))
BT_ROOT = Path("/www/server/nginx/conf")
BT_SITES = Path("/www/server/panel/vhost/nginx")
SYSTEM_BINS = (Path("/usr/sbin/nginx"), Path("/usr/bin/nginx"))
READ_ONLY = "无法安全确认标准 Nginx 实例，当前配置仅供查看。请在服务器或管理面板中操作。"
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
    content = (
        "server {\n"
        "    listen %d;\n"
        "    server_name %s;\n\n"
        "    location / {\n"
        "        proxy_pass http://%s;\n"
        "        proxy_set_header Host $host;\n"
        "        proxy_set_header X-Real-IP $remote_addr;\n"
        "        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;\n"
        "        proxy_set_header X-Forwarded-Proto $scheme;\n"
        "    }\n"
        "}\n"
    ) % (port, domain, upstream)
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


def layouts():
    return {
        SYSTEM_BINS[0]: ROOT,
        SYSTEM_BINS[1]: ROOT,
        Path("/www/server/nginx/sbin/nginx"): BT_ROOT,
        Path("/usr/local/nginx/sbin/nginx"): Path("/usr/local/nginx/conf"),
        Path("/usr/local/openresty/nginx/sbin/nginx"): Path("/usr/local/openresty/nginx/conf"),
        Path("/opt/nginx/sbin/nginx"): Path("/opt/nginx/conf"),
        Path("/usr/local/sbin/nginx"): Path("/usr/local/etc/nginx"),
        Path("/usr/local/bin/nginx"): Path("/usr/local/etc/nginx"),
    }


def trusted_binary(path):
    # Never run a command taken from PATH, the process title or an include.
    if path not in SYSTEM_BINS or path.resolve() != path or not os.access(path, os.X_OK):
        return False
    for item in (path, *path.parents):
        info = item.lstat()
        if info.st_uid != 0 or info.st_mode & 0o022:
            return False
    return True


def master_config(command, default, roots):
    # Nginx rewrites its process title. Only accept a literal known nginx.conf,
    # never use arguments from /proc to construct commands or arbitrary paths.
    parts = command.split()
    if not parts:
        return None, False
    root = default
    seen = custom = False
    i = 1
    while i < len(parts):
        flag = parts[i]
        if flag == "-g" and " ".join(parts[i+1:]) == "daemon on; master_process on;":
            break
        if flag.startswith("-p"):
            custom = True
            if flag == "-p":
                i += 1
        elif flag.startswith("-c"):
            if seen:
                return None, False
            seen = True
            if flag == "-c":
                i += 1
                if i == len(parts):
                    return None, False
                filename = parts[i]
            else:
                filename = flag[2:]
            root = next((r for r in roots if str(r / MAIN) == filename), None)
        else:
            return root, False
        i += 1
    return root, root == default and not custom


def running_masters(binaries, roots):
    """Read bounded kernel records only. None means instance identity is uncertain."""
    masters = []
    try:
        with os.scandir("/proc") as entries:
            for index, entry in enumerate(entries):
                if index >= 16384:
                    return None
                if not entry.name.isdecimal():
                    continue
                process = Path(entry.path)
                try:
                    with (process / "comm").open("rb") as stream:
                        if stream.read(32).strip() != b"nginx":
                            continue
                    with (process / "cmdline").open("rb") as stream:
                        title = stream.read(4097)
                    prefix = b"nginx: master process "
                    if not title.startswith(prefix):
                        continue
                    if len(title) > 4096:
                        return None
                    title = title.rstrip(b"\0")
                    if b"\0" in title:
                        return None
                    exe = process / "exe"
                    binary = Path(os.readlink(exe))
                    if binary not in binaries or not exe.samefile(binary):
                        return None
                    command = title[len(prefix):].decode("utf-8", "replace")
                    root, standard = master_config(command, binaries[binary], roots)
                    masters.append((root, binary, standard, entry.name))
                except (FileNotFoundError, ProcessLookupError):
                    continue
    except OSError:
        return None
    return masters


def discover(action):
    known = layouts()
    roots = list(dict.fromkeys(known.values()))
    binaries = {}
    denied = False
    for binary, root in known.items():
        try:
            if stat.S_ISREG(binary.lstat().st_mode):
                binaries[binary] = root
        except (FileNotFoundError, NotADirectoryError):
            continue
        except PermissionError:
            denied = True
    masters = running_masters(binaries, roots)
    require(not masters or len(masters) == 1, "检测到多个 Nginx 主进程，无法确定正在使用的配置")
    active = masters[0] if masters else None
    if active:
        require(active[0], "Nginx 使用了不支持的自定义配置路径，请在服务器上查看")
        candidates = [active[0]]
    else:
        candidates = list(dict.fromkeys(list(binaries.values()) + roots))
    for root in candidates:
        main = root / MAIN
        try:
            info = main.lstat()
        except FileNotFoundError:
            continue
        except PermissionError:
            if active or root in binaries.values():
                raise
            denied = True
            continue
        except NotADirectoryError:
            raise Rejected("请检查 Nginx 配置目录 " + str(root))
        require(root.resolve() == root and main.resolve() == main, "配置根目录或主配置是链接，请手动管理")
        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1, "nginx.conf 不是独立的常规文件")
        if action == "list":
            return root, None
        if not binaries and denied:
            raise PermissionError
        require(binaries, "当前服务器未检测到Nginx")
        require(root == ROOT and masters is not None, READ_ONLY)
        if active:
            _, binary, standard, pid = active
            require(standard, READ_ONLY)
        else:
            require(len(binaries) == 1 and action != "reload" and not denied, READ_ONLY)
            binary, pid = next(iter(binaries)), None
        require(binaries[binary] == root and trusted_binary(binary), READ_ONLY)
        return root, (binary, pid, identity(binary.lstat()))
    if denied:
        raise PermissionError
    require(binaries, "当前服务器未检测到Nginx")
    raise Rejected("已检测到 Nginx，未找到主配置文件，请检查 " + str(candidates[0] / MAIN))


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


def nginx_includes(content, scope):
    lexer = shlex.shlex(content, posix=True, punctuation_chars="{};")
    lexer.whitespace_split = True
    words = []
    for word in lexer:
        if not re.fullmatch(r"[{};]+", word):
            words.append(word)
            continue
        for char in word:
            if char == "{":
                scope += (words[0] if words else "?",)
            elif char == "}":
                scope = scope[:-1]
            elif len(words) == 2 and words[0] == "include":
                yield words[1], scope
            words = []


class Config:
    def __init__(self, root, instance):
        self.root = root
        self.instance = instance
        self.main = self.root / MAIN
        require(self.root.resolve() == self.root and self.main.resolve() == self.main,
                "配置根目录或主配置是链接，请手动管理")
        self.files = {}
        self.locations = []
        self.bytes = self.entries = self.patterns = 0
        self.visit(self.main, (), 0)
        require(self.main in self.files, "找不到可读取的常规主配置文件")

    def visit(self, path, scope, depth, panel=False):
        if path in self.files:
            return
        require(depth <= 12 and len(self.files) < 128, "配置引用过深或文件过多")
        if panel and (path.parent != BT_SITES or path.suffix != ".conf" or path.resolve() != path):
            return
        text = read_config(BT_SITES if panel else self.root, path)
        if text is None:
            return
        self.bytes += len(text.encode())
        require(self.bytes <= 3 * 1024 * 1024, "配置总大小超过 3 MiB")
        self.files[path] = text
        if panel:
            # Only the named site files are readable, never follow their includes.
            return
        for value, context in nginx_includes(text, scope):
            self.patterns += 1
            require(self.patterns <= 512, "配置引用数量过多")
            if len(value) > 1024 or "$" in value or ".." in Path(value).parts:
                continue
            target = self.root / value
            parent = target.parent
            pattern = target.name
            is_site = (self.root == BT_ROOT and path == self.main and context == ("http",) and parent == BT_SITES
                       and (pattern == "*.conf" or allowed(BT_SITES, target) and target.suffix == ".conf"))
            if is_site:
                if parent.resolve() != parent:
                    continue
            elif not allowed(self.root, parent, True) or not allowed(self.root, parent.resolve(), True):
                continue
            if context == ("http",) and parent.parent == self.root and (parent.name, pattern) in SITE_INCLUDES:
                if parent.resolve() == parent:
                    self.locations.append((SITE_INCLUDES.index((parent.name, pattern)), parent))
            if not any(char in pattern for char in "*?["):
                self.visit(target, context, depth + 1, is_site)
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
                self.visit(match, context, depth + 1, is_site)

    def listing(self):
        return [
            {"name": str(path), "main": path == self.main,
             "content": "已隐藏可能含有凭据的配置，请在服务器上查看。" if PRIVATE_TEXT.search(text) else text}
            for path, text in self.files.items()
        ]

    def plan(self, cmd):
        slug, content = site(cmd)
        require(self.locations, "请先在 nginx.conf 的 http 块启用 include /etc/nginx/conf.d/*.conf;")
        _, directory = min(self.locations)
        target = directory / (slug + ".conf")
        require(not os.path.lexists(target), "目标配置已存在，不能覆盖")
        digest = hashlib.sha256()
        digest.update(str(self.instance).encode() + b"\0")
        for path, text in self.files.items():
            digest.update(str(path).encode() + b"\0" + text.encode() + b"\0")
        digest.update(str(target).encode() + b"\0" + content.encode() + b"\0")
        return {"name": str(target), "content": content, "hint": "", "token": digest.hexdigest()}


def invoke(config, action):
    require(discover(action) == (config.root, config.instance), "Nginx 实例已变化，请刷新后重试")
    binary = str(config.instance[0])
    args = ["-t"] if action == "validate" else ["-s", "reload"]
    args.extend(["-c", str(config.main)])
    result = subprocess.run(
        [binary] + args, cwd=config.root, stdin=subprocess.DEVNULL,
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


def install(config, plan):
    target = Path(plan["name"])
    folder = target.parent
    content = plan["content"].encode()
    fd = created_dir = None
    written = 0
    try:
        if not folder.exists():
            folder.mkdir(mode=0o755)
            created_dir = identity(folder.lstat())
        require(folder.resolve() == folder and folder.is_dir(), "配置目录不可用或是链接")
        require(os.name == "nt" or not (folder.stat().st_mode & 0o002), "配置目录允许任意用户写入")
        fd = os.open(target, os.O_RDWR | os.O_EXCL | os.O_CREAT | SAFE_OPEN, 0o644)
        written = os.write(fd, content)
        require(written == len(content), "配置写入不完整")
        os.fsync(fd)
        invoke(config, "validate")
    except Exception:
        # Leave the site file in place if an administrator changed it during validation.
        conflict = False
        if fd is not None:
            conflict = not unchanged(fd, target, content[:written])
            os.close(fd)
            fd = None
            if not conflict:
                target.unlink()
        if created_dir and identity(folder.lstat()) == created_dir:
            try:
                folder.rmdir()
            except OSError:
                pass
        require(not conflict, "校验期间文件已被其他人修改，未回滚变化的文件，请立即检查配置")
        raise
    finally:
        if fd is not None:
            os.close(fd)


@contextmanager
def lock_main(root):
    """Serialize reads, creates and reloads from concurrent SSH channels."""
    main = root / MAIN
    require(root.resolve() == root and main.resolve() == main, "配置根目录或主配置是链接，请手动管理")
    before = main.lstat()
    require(stat.S_ISREG(before.st_mode) and before.st_nlink == 1, "nginx.conf 不是独立的常规文件")
    with os.fdopen(os.open(main, os.O_RDONLY | SAFE_OPEN), "rb") as guard:
        require(identity(before) == identity(os.fstat(guard.fileno())), "主配置文件已变化，请刷新")
        if os.name == "posix":
            try:
                fcntl.flock(guard.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise Rejected("已有配置操作正在进行，请稍后重试")
        yield


def handle(cmd):
    require(isinstance(cmd, dict) and cmd.get("tool") == "nginx", "未知代理服务")
    action = cmd.get("action")
    require(action in ("list", "preview", "create", "validate", "reload"), "未知代理操作")
    root, instance = discover(action)
    with lock_main(root):
        return execute(Config(root, instance), action, cmd)


def execute(config, action, cmd):
    if action == "list":
        return config.listing()
    if action in ("preview", "create"):
        plan = config.plan(cmd)
        if action == "preview":
            return [plan]
        require(cmd.get("token") == plan["token"], "预览已失效，请重新预览后再创建")
        install(config, plan)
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
