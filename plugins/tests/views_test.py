"""Check API 2 view contracts without starting an SSH client or any services."""
import json
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]


def read(name, file):
    return json.loads((ROOT / name / file).read_text(encoding="utf-8"))


class ViewTests(unittest.TestCase):
    def test_snapshots_are_declarative_and_actions_are_explicit(self):
        tabs = set()
        for tool in ("caddy", "docker", "firewalld", "nginx", "pm2"):
            with self.subTest(plugin=tool):
                meta = read(tool, "plugin.json")
                self.assertEqual(meta["api"], 2)
                self.assertEqual(meta["id"], tool)
                entry = {"docker": "remote.sh", "pm2": "remote.js"}.get(tool, "remote.py")
                self.assertEqual([p.name for p in (ROOT / tool).glob("remote.*")], [entry])
                self.assertEqual(meta.get("runtime","python3"), {"docker":"sh","pm2":"node"}.get(tool, "python3"))
                self.assertNotIn(meta["tab"], tabs)
                tabs.add(meta["tab"])
                view = read(tool, "view.json")
                self.assertTrue(view.get("columns") or view.get("reader"))
                declared = {"list"}
                for cmd in view["commands"]:
                    declared.add(cmd["action"])
                    if "preview" in cmd:
                        declared.add(cmd["preview"])
                        self.assertTrue(cmd["confirm"])
                    if cmd["result"] in ("table", "refresh") or cmd["action"] == "reload":
                        self.assertTrue(cmd["confirm"])
                    params = list(cmd.get("bind", {})) + [f["key"] for f in cmd.get("fields", [])]
                    self.assertEqual(len(params), len(set(params)))
                    self.assertFalse(set(params) & {"tool", "op", "id", "action", "remoteSource", "remoteRuntime", "sshPort", "token"})
                self.assertEqual(declared, set(meta["actions"]))

    def test_docker_terminal_requires_running_container_identity(self):
        terminal, = [cmd for cmd in read("docker", "view.json")["commands"]
                     if cmd["action"] == "terminal"]
        self.assertEqual(terminal, {
            "title": "终端", "action": "terminal", "result": "terminal", "row": True,
            "when": {"key": "state", "values": ["running"]},
            "bind": {"target": "id", "name": "name"},
        })

    def test_remote_log_request_and_reverse_proxy_review(self):
        logs, = [cmd for cmd in read("docker", "view.json")["commands"] if cmd["action"] == "logs"]
        self.assertTrue(logs["row"] and logs["rightClick"])
        self.assertEqual(logs["result"], "stream")
        self.assertEqual(logs["bind"], {"target": "id", "name": "name"})
        self.assertEqual(logs["fields"][0]["default"], "200")
        for tool in ("nginx", "caddy"):
            view = read(tool, "view.json")
            self.assertEqual(view["reader"], "content")
            create, = [cmd for cmd in view["commands"] if cmd["action"] == "create"]
            self.assertEqual(create["preview"], "preview")
            self.assertEqual({f["key"] for f in create["fields"]}, {"domain", "port", "upstream"})

    def test_block_cards_are_opt_in_and_keep_the_original_reader(self):
        config = read("nginx", "view.json")
        self.assertEqual(config["reader"], "content")
        self.assertTrue({"http", "stream", "events", "server", "location", "upstream"}
                        <= config["blockIcons"].keys())
        self.assertNotIn("blockIcons", read("caddy", "view.json"))

    def test_monitor_is_opt_in_and_presents_bidirectional_rates(self):
        view = read("firewalld", "view.json")
        monitor, = [cmd for cmd in view["commands"] if cmd["action"] == "monitor"]
        self.assertEqual(monitor["result"], "sample")
        self.assertEqual(view["rows"], "ports")
        self.assertEqual(view["sampleKey"], "key")
        fields = {col["key"]: col for col in view["columns"]}
        self.assertTrue({"process", "protocol", "port"} <= set(fields))
        self.assertEqual(fields["rx"]["format"], "rate")
        self.assertEqual(fields["tx"]["format"], "rate")
