"""One local firewalld request. No permanent rules, packet logs or background jobs."""
import base64
import collections
import json
import os
import re
import socket
import struct
import subprocess
import sys
import time


class RequestError(Exception):
    pass


def check(test, text):
    if not test:
        raise RequestError(text)


def run(*args):
    try:
        result = subprocess.run(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL, timeout=6, check=False,
                                env=dict(os.environ, LC_ALL="C"))
    except FileNotFoundError:
        raise RequestError("找不到 " + args[0] + "，请检查是否安装并在 PATH 中")
    check(result.returncode == 0, args[0] + " 执行失败，请检查服务状态和当前账号权限")
    check(len(result.stdout) <= 12 * 1024 * 1024, "端口信息过多，请在服务器上检查")
    return result.stdout.decode("utf-8", "replace").strip()


def rules(cmd):
    zone = cmd.get("zone") or run("firewall-cmd", "--get-default-zone")
    zones = run("firewall-cmd", "--get-zones").split()
    check(zone in zones and re.fullmatch(r"[\w.-]{1,64}", zone), "防火墙区域无效，请刷新")
    args = ("firewall-cmd", "--zone=" + zone)
    ports = run(*args, "--list-ports").split()
    services = run(*args, "--list-services").split()
    message = ""
    if cmd["action"] in ("open", "close"):
        port, proto = cmd["port"], cmd["protocol"]
        check(type(port) == int and 0 < port <= 65535 and proto in ("tcp", "udp"), "端口无效")
        connection = os.environ.get("SSH_CONNECTION", "").split()
        check(len(connection) == 4 and connection[-1].isdigit(), "无法核实 SSH 管理端口，已取消操作")
        check(port not in (22, int(connection[-1]), cmd["sshPort"]), "禁止更改 SSH 管理端口")
        target = str(port) + "/" + proto
        adding = cmd["action"] == "open"
        check((target in ports) != adding, "端口规则已变化，请刷新")
        run(*args, ("--add-port=" if adding else "--remove-port=") + target)
        ports = run(*args, "--list-ports").split()
        check((target in ports) == adding, "未确认端口规则变更，请刷新核实")
        message = ("已临时开放 " if adding else "已移除运行时端口规则 ") + target
    return dict(zone=zone, zones=zones, rules=ports, services=services, message=message)


def sockets(output):
    # Identity for a TCP delta lives only in this process. Peer addresses
    # and full socket listings never leave the machine.
    names = collections.defaultdict(set)
    listening = set()
    counters = {}
    for line in output.splitlines():
        row = line.split(None, 6)
        if len(row) < 6 or row[0] not in ("tcp", "udp"):
            continue
        proto, state, _, _, local, peer = row[:6]
        number = local.rsplit(":", 1)[-1]
        if not number.isdecimal() or not 0 < int(number) <= 65535:
            continue
        key = (proto, int(number))
        owners = names[key]
        check(len(names) <= 4096, "端口数量超过 4096，请在服务器上检查")
        if state in ("LISTEN", "UNCONN"):
            listening.add(key)
        extra = row[6] if len(row) == 7 else ""
        for name, pid in re.findall(r'\("([^"]{1,96})",pid=(\d+)', extra):
            owners.add(f"{name} ({pid})")
        if proto == "tcp" and state == "ESTAB":
            tcp = dict(re.findall(r"\b(bytes_received|bytes_acked):(\d+)", extra))
            if tcp:
                counters[(key, local, peer)] = tuple(int(tcp.get(k, 0)) for k in ("bytes_received", "bytes_acked"))
    return names, listening, counters


def read_sockets():
    return sockets(run("ss", "-H", "-O", "-tuanpi"))


def traffic_key(buf, count, local):
    # Inspect only the local endpoint and port in the IP and transport
    # headers. Non-first fragments and unsupported extension chains are skipped.
    if count < 24:
        return None
    version = buf[0] >> 4
    if version == 4:
        width = (buf[0] & 15) * 4
        if width < 20 or width + 4 > count or buf[6] & 31 or buf[7]:
            return None
        address, size, protocol = 12, 4, buf[9]
    elif version == 6 and count >= 44:
        address, size, protocol, width = 8, 16, buf[6], 40
    else:
        return None
    if protocol not in (6, 17):
        return None
    offset = address + size * local
    port = struct.unpack_from("!H", buf, width + 2 * local)[0]
    return bytes(buf[offset:offset + size]), ("tcp" if protocol == 6 else "udp", port)


def measure(ports):
    # Receive a short header in a reusable buffer, never enter promiscuous
    # mode. MSG_TRUNC reports full L3 length without copying the full packet.
    interfaces = json.loads(run("ip", "-j", "address", "show"))
    addresses = {socket.inet_pton(socket.AF_INET if a["family"] == "inet" else socket.AF_INET6, a["local"])
                 for iface in interfaces for a in iface.get("addr_info", [])
                 if a.get("family") in ("inet", "inet6") and a.get("local")}
    totals = collections.defaultdict(lambda: [0, 0])
    header = bytearray(44)
    with socket.socket(socket.AF_PACKET, socket.SOCK_DGRAM, socket.htons(3)) as link:
        link.settimeout(0.1)
        start = time.monotonic()
        # Bound work on hosts with heavy background traffic.
        for _ in range(40000):
            if time.monotonic() - start >= 2:
                break
            try:
                length, addr = link.recvfrom_into(header, len(header), socket.MSG_TRUNC)
            except socket.timeout:
                continue
            if addr[1] not in (0x0800, 0x86DD) or addr[2] not in (socket.PACKET_OUTGOING, socket.PACKET_HOST):
                continue
            outbound = addr[2] == socket.PACKET_OUTGOING
            result = traffic_key(header, min(length, len(header)), 0 if outbound else 1)
            if result and result[0] in addresses and result[1] in ports:
                totals[result[1]][int(outbound)] += length
        elapsed = time.monotonic() - start
    check(elapsed >= 1.95, "端口流量过高，已停止采样以保护服务器")
    return {key: [round(n / elapsed) for n in totals[key]] for key in ports}


def tcp_estimate(before, after, elapsed):
    totals = collections.defaultdict(lambda: [0, 0])
    for identity in before.keys() & after.keys():
        old, new = before[identity], after[identity]
        if old[0] <= new[0] and old[1] <= new[1]:
            for i in (0, 1):
                totals[identity[0]][i] += new[i] - old[i]
    return {key: [round(n / elapsed) for n in pair] for key, pair in totals.items()}


def tag_rows(rows, result, cmd):
    """Attach stable row keys and nonvolatile labels only on rule refresh."""
    table = {}
    for row in rows:
        row["key"] = f"{row['port']}/{row['protocol']}"
        table[row["key"]] = row
    if "rules" not in result:
        return rows
    connection = os.environ.get("SSH_CONNECTION", "").split()
    protected = [22, cmd.get("sshPort")]
    if len(connection) == 4 and connection[-1].isdigit():
        protected.append(int(connection[-1]))
    ranges = []
    for rule in result["rules"]:
        parsed = re.fullmatch(r"(\d+)(?:-(\d+))?/(tcp|udp)", rule)
        if not parsed:
            continue
        port, last, protocol = parsed.groups()
        if last:
            ranges.append((int(port), int(last), protocol))
        elif 0 < int(port) <= 65535:
            item = table.setdefault(rule, dict(key=rule, port=int(port), protocol=protocol,
                                               listening=None, process="", rx=None, tx=None))
            item["single"] = rule
    for row in table.values():
        port = row["port"]
        if port in protected:
            row["rule"] = "protected"
        elif row.get("single"):
            row["rule"] = "single"
        elif any(proto == row["protocol"] and lo <= port <= hi for lo, hi, proto in ranges):
            row["rule"] = "range"
        else:
            row["rule"] = "none"
    return sorted(table.values(), key=lambda p: (p["port"], p["protocol"]))


def handle(cmd):
    check(cmd.get("tool") == "firewalld" and cmd.get("action") in ("list", "monitor", "open", "close"),
          "不支持的防火墙操作")
    # Resolve prerequisites before attempting any runtime change.
    owners, listening, before = read_sockets()
    speeds = {}
    if cmd["action"] == "monitor":
        result = {}
        note = "本机 TCP / UDP，约 2 秒 IP 层采样，含协议头。转发、虚拟接口和短连接可能产生误差。"
        start = time.monotonic()
        try:
            speeds = measure(owners)
        except (OSError, AttributeError, ValueError, subprocess.TimeoutExpired, RequestError) as exc:
            if isinstance(exc, RequestError) and "已停止采样" in str(exc):
                raise
            time.sleep(max(0, 2 - (time.monotonic() - start)))
            owners, listening, after = read_sockets()
            speeds = tcp_estimate(before, after, time.monotonic() - start)
            note = "降级采样：仅估算持续 TCP 连接的收发量。UDP、短连接或无计数器显示 —。完整采样需要 ip 和 CAP_NET_RAW。"
    else:
        result = rules(cmd)
        note = "本机端口来自 ss，进程可见性取决于权限。点击监控后采样。"
    rows = []
    for key, names in sorted(owners.items(), key=lambda pair: pair[0][1]):
        rx, tx = speeds.get(key, (None, None))
        label = "、".join(sorted(names)[:12]) or "不可见"
        if len(names) > 12:
            label += f" 等 {len(names)} 个进程"
        rows.append(dict(protocol=key[0], port=key[1], process=label, listening=key in listening, rx=rx, tx=tx))
    return dict(result, note=note, ports=tag_rows(rows, result, cmd))


def response(arg):
    try:
        check(len(arg) <= 16384, "请求过长")
        cmd = json.loads(base64.b64decode(arg, validate=True))
        result = json.dumps(dict(ok=True, items=[handle(cmd)]), ensure_ascii=False).encode()
        check(len(result) < 4 * 1024 * 1024 - 1, "端口信息过多")
        return result
    except RequestError as error:
        text = str(error)
    except subprocess.TimeoutExpired:
        text = "命令超时，请刷新核实防火墙状态"
    except Exception:
        text = "防火墙请求失败，请核对服务、权限和端口信息"
    return json.dumps(dict(ok=False, text=text)).encode()


if __name__ == "__main__":
    sys.stdout.buffer.write(response(sys.argv[1] if len(sys.argv) == 2 else "") + b"\n")
