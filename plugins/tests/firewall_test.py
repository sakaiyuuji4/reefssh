"""Offline checks for firewalld. All commands, sockets and sample times are simulated."""
import base64
import importlib.util
import ipaddress
import json
import struct
import unittest
from contextlib import nullcontext
from pathlib import Path
from types import SimpleNamespace
from unittest import mock


PROJECT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("firewall", PROJECT / "firewalld/remote.py")
fw = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(fw)

SS = """tcp LISTEN 0 511 *:443 *:* users:(("nginx",pid=301,fd=7),("nginx",pid=302,fd=9))
tcp ESTAB 0 0 192.0.2.10:443 198.51.100.8:55123 users:(("nginx",pid=301,fd=8)) bytes_received:1200 bytes_acked:3600
tcp ESTAB 0 0 192.0.2.10:443 198.51.100.9:50142 bytes_received:200 bytes_acked:400
udp UNCONN 0 0 [2001:db8::1]:53 [::]:* users:(("dns",pid=403,fd=2))
tcp LISTEN 0 20 [::]:53 [::]:*
tcp ESTAB 0 0 192.0.2.10:55500 203.0.113.23:80
tcp LISTEN 0 10 *:0 *:*
udp UNCONN 0 0 *:65536 *:*
tcp LISTEN 0 10 *:invalid *:*
invalid
"""


def header(source, destination, protocol, src_port, dst_port):
    """Synthetic IP and port fields only. No packets are sent."""
    src, dst = (ipaddress.ip_address(a).packed for a in (source, destination))
    if len(src) == 4:
        buf = bytearray(20)
        buf[0], buf[9] = 0x45, protocol
        buf[12:20] = src + dst
    else:
        buf = bytearray(40)
        buf[0], buf[6] = 0x60, protocol
        buf[8:40] = src + dst
    return buf + struct.pack("!HH", src_port, dst_port)


class FirewallTests(unittest.TestCase):
    def setUp(self):
        self.rules = ["443/tcp", "8000-8010/udp"]
        self.writes = []
        self.unexpected = []
        self.commit = True
        self.snapshots = [SS]
        self.clock = SimpleNamespace(monotonic=mock.Mock(return_value=0), sleep=mock.Mock())
        self.socket = SimpleNamespace(
            AF_PACKET=17, SOCK_DGRAM=2, AF_INET=2, AF_INET6=10,
            MSG_TRUNC=32, PACKET_HOST=0, PACKET_OUTGOING=4,
            timeout=TimeoutError, htons=lambda v: v,
            inet_pton=lambda _, a: ipaddress.ip_address(a).packed,
            socket=mock.Mock(side_effect=AssertionError("unexpected socket")),
        )
        self.env = {"SSH_CONNECTION": "198.51.100.22 54000 192.0.2.10 2222"}
        self.runner = mock.Mock(side_effect=self.command)
        for patch in (
            mock.patch.object(fw, "os", SimpleNamespace(environ=self.env)),
            mock.patch.object(fw, "socket", self.socket),
            mock.patch.object(fw, "time", self.clock),
            mock.patch.object(fw.subprocess, "run", self.runner),
        ):
            patch.start()
            self.addCleanup(patch.stop)

    def tearDown(self):
        self.assertEqual(self.unexpected, [], "helper attempted an unexpected command")
        if self.socket.socket.side_effect:
            self.socket.socket.assert_not_called()

    def command(self, args, **options):
        # Accept only the exact argv forms used by this helper. In particular
        # no shell, elevation, permanent operation or reload is allowed.
        if options.get("shell") or options.get("stdin") != fw.subprocess.DEVNULL:
            self.unexpected.append((args, "unsafe subprocess options"))
            raise AssertionError(args)
        if args == ("ss", "-H", "-O", "-tuanpi"):
            result = self.snapshots.pop(0) if len(self.snapshots) > 1 else self.snapshots[0]
        elif args == ("ip", "-j", "address", "show"):
            result = json.dumps([{"addr_info": [
                {"family": "inet", "local": "192.0.2.10"},
                {"family": "inet6", "local": "2001:db8::1"},
            ]}])
        elif args == ("firewall-cmd", "--get-default-zone"):
            result = "public"
        elif args == ("firewall-cmd", "--get-zones"):
            result = "public trusted"
        elif len(args) == 3 and args[0] == "firewall-cmd" and args[1] in (
                "--zone=public", "--zone=trusted"):
            flag = args[2]
            if flag == "--list-ports":
                result = " ".join(self.rules)
            elif flag == "--list-services":
                result = "ssh dhcpv6-client"
            elif flag in ("--add-port=8053/udp", "--remove-port=443/tcp"):
                self.writes.append(args)
                if self.commit:
                    if flag.startswith("--add"):
                        self.rules.append("8053/udp")
                    else:
                        self.rules.remove("443/tcp")
                result = "success"
            else:
                self.unexpected.append(args)
                raise AssertionError(args)
        else:
            self.unexpected.append(args)
            raise AssertionError(args)
        return SimpleNamespace(returncode=0, stdout=result.encode())

    def request(self, action, ok=True, **kwargs):
        cmd = dict(tool="firewalld", action=action, sshPort=2200, port=443, protocol="tcp", zone="")
        cmd.update(kwargs)
        data = fw.response(base64.b64encode(json.dumps(cmd).encode()).decode())
        self.assertNotIn(b"\n", data)
        response = json.loads(data)
        self.assertEqual(response["ok"], ok, str(response)[:300])
        return response["items"][0] if ok else response["text"]

    def test_list_parses_ss_and_exposes_no_peer_addresses(self):
        item = self.request("list")
        self.assertEqual(item["zone"], "public")
        self.assertEqual(item["zones"], ["public", "trusted"])
        self.assertEqual(item["rules"], self.rules)
        self.assertEqual(item["services"], ["ssh", "dhcpv6-client"])
        rows = {(p["protocol"], p["port"]): p for p in item["ports"]}
        self.assertEqual(set(rows), {("tcp", 443), ("tcp", 53), ("udp", 53), ("tcp", 55500)})
        self.assertEqual(rows["tcp", 443]["process"], "nginx (301)、nginx (302)")
        self.assertTrue(rows["tcp", 443]["listening"])
        self.assertTrue(rows["udp", 53]["listening"])
        self.assertEqual(rows["udp", 53]["process"], "dns (403)")
        self.assertEqual(rows["tcp", 53]["process"], "不可见")
        self.assertFalse(rows["tcp", 55500]["listening"])
        self.assertTrue(all(p["rx"] is None and p["tx"] is None for p in item["ports"]))
        self.assertNotIn("198.51.100.", str(item))
        self.assertNotIn("203.0.113.", str(item))
        self.assertEqual(self.writes, [])

    def test_native_labels_cover_inactive_rules_ranges_and_management_ports(self):
        self.rules.extend(["9999/tcp", "2222/tcp"])
        self.snapshots = [SS + "udp UNCONN 0 0 *:8001 *:*\n"]
        item = self.request("list")
        rows = {row["key"]: row for row in item["ports"]}
        self.assertEqual(rows["443/tcp"]["single"], "443/tcp")
        self.assertEqual(rows["9999/tcp"]["rule"], "single")
        self.assertIsNone(rows["9999/tcp"]["listening"])
        self.assertEqual(rows["2222/tcp"]["rule"], "protected")
        self.assertEqual(rows["8001/udp"]["rule"], "range")
        self.assertEqual(rows["53/tcp"]["rule"], "none")
        self.assertEqual(self.writes, [])

    def test_monitor_counts_local_direction_for_tcp_udp_and_ipv6(self):
        packets = [
            (header("198.51.100.8", "192.0.2.10", 6, 50100, 443), 2400, 0),
            (header("192.0.2.10", "198.51.100.8", 6, 443, 50100), 8000, 4),
            (header("2001:db8::2", "2001:db8::1", 17, 45000, 53), 600, 0),
            (header("2001:db8::1", "2001:db8::2", 17, 53, 45000), 900, 4),
            # Same port, but the destination is not local.
            (header("198.51.100.8", "192.0.2.99", 6, 50100, 443), 4000, 0),
        ]
        stream = iter(packets)

        def recv(buf, size, flags):
            self.assertEqual((size, flags), (44, self.socket.MSG_TRUNC))
            data, length, direction = next(stream)
            buf[:len(data)] = data
            family = 0x0800 if data[0] >> 4 == 4 else 0x86DD
            return length, ("mock0", family, direction)

        link = SimpleNamespace(settimeout=mock.Mock(), recvfrom_into=recv)
        self.socket.socket.side_effect = None
        self.socket.socket.return_value = nullcontext(link)
        self.clock.monotonic.side_effect = [0] * (len(packets) + 2) + [2, 2]
        result = self.request("monitor")
        self.assertNotIn("rules", result)
        speed = {(p["protocol"], p["port"]): (p["rx"], p["tx"]) for p in result["ports"]}
        self.assertEqual(speed["tcp", 443], (1200, 4000))
        self.assertEqual(speed["udp", 53], (300, 450))
        self.assertEqual(speed["tcp", 53], (0, 0))
        self.assertTrue(all(c.args[0][0] in ("ss", "ip") for c in self.runner.call_args_list))

    def test_skips_truncated_non_initial_fragments_and_other_protocols(self):
        buf = header("192.0.2.10", "198.51.100.1", 6, 443, 51000)
        self.assertIsNone(fw.traffic_key(buf, 19, 0))
        buf[7] = 1
        self.assertIsNone(fw.traffic_key(buf, len(buf), 0))
        buf[7], buf[9] = 0, 1
        self.assertIsNone(fw.traffic_key(buf, len(buf), 1))

    def test_fallback_ignores_resets_new_connections_and_missing_counters(self):
        second = SS.replace("received:1200", "received:1600").replace("acked:3600", "acked:5000")
        second = second.replace("received:200", "received:1")
        second += "tcp ESTAB 0 0 192.0.2.10:443 198.51.100.7:12345 bytes_received:50000\n"
        self.snapshots.append(second)
        self.clock.monotonic.side_effect = [0, 0, 2]
        with mock.patch.object(fw, "measure", side_effect=PermissionError):
            result = self.request("monitor")
        speed = {(p["protocol"], p["port"]): (p["rx"], p["tx"]) for p in result["ports"]}
        self.assertEqual(speed["tcp", 443], (200, 700))
        self.assertEqual(speed["udp", 53], (None, None))
        self.assertEqual(speed["tcp", 55500], (None, None))
        self.assertIn("TCP", result["note"])
        self.assertEqual(self.writes, [])

    def test_runtime_changes_are_single_port_and_checked_after_writing(self):
        opened = self.request("open", port=8053, protocol="udp", zone="trusted")
        self.assertIn("8053/udp", opened["rules"])
        self.request("open", ok=False, port=8053, protocol="udp", zone="trusted")
        closed = self.request("close", zone="trusted")
        self.assertNotIn("443/tcp", closed["rules"])
        self.assertIn("8000-8010/udp", closed["rules"])
        self.assertEqual(closed["services"], ["ssh", "dhcpv6-client"])
        self.assertEqual(self.writes, [
            ("firewall-cmd", "--zone=trusted", "--add-port=8053/udp"),
            ("firewall-cmd", "--zone=trusted", "--remove-port=443/tcp"),
        ])
        self.rules.append("443/tcp")
        self.commit = False
        self.assertIn("未确认", self.request("close", ok=False))

    def test_rejects_ssh_ports_and_unknown_connection(self):
        # Default, configured client port and actual server port may differ.
        for port in (22, 2200, 2222):
            self.assertIn("SSH", self.request("open", ok=False, port=port))
            self.rules.append(f"{port}/tcp")
            self.assertIn("SSH", self.request("close", ok=False, port=port))
        self.env.clear()
        self.assertIn("SSH", self.request("close", ok=False))
        self.assertEqual(self.writes, [])

    def test_invalid_requests_and_non_explicit_rules_cannot_write(self):
        for fields in ({"port": -1}, {"port": 0}, {"port": 65536}, {"port": True},
                       {"port": "80/tcp"}, {"port": 80.5}, {"port": "8000-8010"},
                       {"zone": "public --permanent"}, {"zone": "public\n"},
                       {"zone": "absent"}, {"protocol": "tcp --reload"},
                       {"tool": "other"}, {"port": 8001, "protocol": "udp"}):
            with self.subTest(fields=fields):
                self.request("close", ok=False, **fields)
        self.request("reload", ok=False)
        self.assertFalse(json.loads(fw.response("not base64"))["ok"])
        self.assertFalse(json.loads(fw.response("a" * 16385))["ok"])
        self.assertEqual(self.writes, [])


if __name__ == "__main__":
    unittest.main()
