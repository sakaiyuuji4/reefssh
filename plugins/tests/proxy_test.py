"""Offline checks for the stdin proxy helper. No real config or service calls."""
import base64
import importlib.util
import json
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock


PROJECT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("proxy", PROJECT / "nginx/remote.py")
proxy = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(proxy)
READ_MASTERS = proxy.running_masters
SPEC_CADDY = importlib.util.spec_from_file_location("caddy", PROJECT / "caddy/remote.py")
caddy = importlib.util.module_from_spec(SPEC_CADDY)
SPEC_CADDY.loader.exec_module(caddy)


class ProxyTests(unittest.TestCase):
    def setUp(self):
        work = PROJECT / ".build"
        work.mkdir(exist_ok=True)
        temporary = tempfile.TemporaryDirectory(dir=work, prefix="proxy-test-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.roots = {name: self.root / name for name in ("nginx", "caddy")}
        for directory in self.roots.values():
            directory.mkdir()
        self.binary = self.root / "nginx-bin"
        self.binary.touch()
        self.panel = self.root / "bt-conf"
        self.sites = self.root / "bt-sites"
        self.custom = self.root / "local-conf"
        self.bt_binary = self.root / "bt-nginx"
        self.layouts = {self.binary: self.roots["nginx"], self.bt_binary: self.panel,
                        self.root / "local-nginx": self.custom}
        self.master = (self.roots["nginx"], self.binary, True, "101")
        self.masters = mock.Mock(return_value=[self.master])
        for patch in [
            mock.patch.object(proxy, "ROOT", self.roots["nginx"]),
            mock.patch.object(caddy, "ROOT", self.roots["caddy"]),
            mock.patch.object(caddy.shutil, "which", return_value="/test/bin/service"),
            mock.patch.object(proxy, "BT_ROOT", self.panel),
            mock.patch.object(proxy, "BT_SITES", self.sites),
            mock.patch.object(proxy, "layouts", return_value=self.layouts),
            mock.patch.object(proxy, "trusted_binary", return_value=True),
            mock.patch.object(proxy, "running_masters", self.masters),
        ]:
            patch.start()
            self.addCleanup(patch.stop)
        runner = mock.patch.object(proxy.subprocess, "run", return_value=SimpleNamespace(returncode=0))
        self.run_service = runner.start()
        self.addCleanup(runner.stop)
        self.nginx = self.roots["nginx"] / "nginx.conf"
        self.caddy = self.roots["caddy"] / "Caddyfile"
        self.nginx.write_bytes(b"http { include conf.d/*.conf; }\n")
        self.caddy.write_bytes(b":8080 {\r\n    respond \"ok\"\r\n}\r\n")

    def request(self, tool, action, ok=True, **kwargs):
        cmd = dict(tool=tool, action=action, domain="test.example", upstream="127.0.0.1:8123", port=8080)
        cmd.update(kwargs)
        encoded = base64.b64encode(json.dumps(cmd).encode()).decode()
        response = (caddy if tool == "caddy" else proxy).response(encoded)
        self.assertLess(len(response) + 1, proxy.OUTPUT_LIMIT)
        self.assertNotIn(b"\n", response)
        result = json.loads(response)
        self.assertEqual(result["ok"], ok, str(result)[:300])
        return result["items"] if ok else result["text"]

    def test_nested_globs_cycles_and_sensitive_paths(self):
        directory = self.roots["nginx"] / "conf.d"
        directory.mkdir()
        (directory / "one.conf").write_bytes(b"include nginx.conf; include extra.conf;")
        (directory / "two.conf").write_bytes(b"proxy_set_header Authorization 'private value';")
        (directory / "credentials.conf").write_bytes(b"blocked")
        (directory / "secret.pem").write_bytes(b"blocked")
        (self.root / "outside.conf").write_bytes(b"blocked")
        (self.roots["nginx"] / "extra.conf").write_bytes(b"include ../outside.conf;")
        items = self.request("nginx", "list")
        self.assertEqual(len(items), 4)
        self.assertEqual(sum(item["main"] for item in items), 1)
        self.assertNotIn("blocked", str(items))
        self.assertNotIn("private value", str(items))
        self.run_service.assert_not_called()

    def test_caddy_missing_service_and_config(self):
        self.caddy.unlink()
        self.caddy.parent.rmdir()
        with mock.patch.object(caddy.shutil, "which", return_value=None):
            self.assertEqual(self.request("caddy", "list", False), "当前服务器未检测到Caddy")
        self.assertIn("/etc/caddy/Caddyfile", self.request("caddy", "list", False))
        self.run_service.assert_not_called()

    def test_caddy_can_read_existing_config_without_binary(self):
        with mock.patch.object(caddy.shutil, "which", return_value=None):
            self.assertEqual(len(self.request("caddy", "list")), 1)
            self.assertEqual(self.request("caddy", "validate", False), "当前服务器未检测到Caddy")
        self.run_service.assert_not_called()

    def test_caddy_denied_and_invalid_files_are_not_reported_as_missing(self):
        with mock.patch.object(caddy.shutil, "which", return_value=None) as which:
            with mock.patch.object(Path, "lstat", side_effect=PermissionError):
                self.assertIn("权限不足", self.request("caddy", "list", False))
            self.caddy.unlink()
            self.caddy.mkdir()
            self.assertIn("不是常规文件", self.request("caddy", "list", False))
            with mock.patch.object(Path, "resolve", return_value=self.root / "elsewhere"):
                self.assertIn("链接", self.request("caddy", "list", False))
            which.assert_not_called()
        self.run_service.assert_not_called()

    def test_import_resolves_relative_to_caddyfile_fragment(self):
        directory = self.roots["caddy"] / "sites"
        directory.mkdir()
        self.caddy.write_bytes(b"import sites/*.caddy\n")
        (directory / "one.caddy").write_bytes(b'import "sub/file.conf"\n')
        (directory / "sub").mkdir()
        (directory / "sub/file.conf").write_bytes(b"route {}\n")
        self.assertEqual(len(self.request("caddy", "list")), 3)

    def test_caddy_prefers_top_level_imports_and_preserves_conf_extension(self):
        self.caddy.write_bytes(b":8080 {\n    import reefssh.d/*.caddy\n}\nimport conf.d/*.conf\n")
        preview = self.request("caddy", "preview")[0]
        self.assertEqual(Path(preview["name"]), self.caddy.parent / "conf.d/reefssh-test.example-8080.conf")
        self.assertFalse(preview["hint"])
        self.run_service.assert_not_called()

    def test_nginx_only_targets_http_scope(self):
        self.nginx.write_bytes(b"stream { include conf.d/*.conf; }\n")
        self.request("nginx", "preview", False)
        main = b'http { include "sites-enabled/*"; include "conf.d/*.conf"; }'
        self.nginx.write_bytes(main)
        preview = self.request("nginx", "preview")[0]
        path = Path(preview["name"])
        self.assertEqual(path.parent.name, "conf.d")
        self.assertEqual(path.suffix, ".conf")
        self.assertEqual(preview["hint"], "")
        self.assertFalse(path.exists())
        self.assertIn("listen 8080;", preview["content"])
        self.assertIn("proxy_pass http://127.0.0.1:8123;", preview["content"])
        self.run_service.assert_not_called()
        self.request("nginx", "create", token=preview["token"])
        self.assertEqual(path.read_bytes(), preview["content"].encode())
        self.assertEqual(self.nginx.read_bytes(), main)
        self.request("nginx", "create", False, token=preview["token"])
        self.assertEqual(self.run_service.call_count, 1)
        args, kwargs = self.run_service.call_args
        self.assertEqual(args[0][1:], ["-t", "-c", str(self.nginx)])
        self.assertFalse(kwargs.get("shell"))

    def test_caddy_initial_import_and_existing_import(self):
        original = self.caddy.read_bytes()
        preview = self.request("caddy", "preview")[0]
        self.assertIn("import reefssh.d/*.caddy", preview["hint"])
        self.assertIn("http://test.example:8080", preview["content"])
        self.assertEqual(self.caddy.read_bytes(), original)
        self.request("caddy", "create", token=preview["token"])
        self.assertEqual(self.caddy.read_bytes(), original + b"\nimport reefssh.d/*.caddy\n")
        self.assertEqual(self.run_service.call_args.args[0][1:],
                         ["validate", "--config", str(self.caddy), "--adapter", "caddyfile"])
        next_plan = self.request("caddy", "preview", domain="other.example")[0]
        self.assertFalse(next_plan["hint"])
        self.request("caddy", "create", domain="other.example", token=next_plan["token"])
        self.assertEqual(self.caddy.read_bytes().count(b"import reefssh.d/"), 1)
        self.assertEqual(len(self.request("caddy", "list")), 3)

    def test_rejects_stale_or_missing_token_and_unmanaged_directory(self):
        preview = self.request("caddy", "preview")[0]
        self.request("caddy", "create", False)
        self.request("caddy", "create", False, upstream="app:8012", token=preview["token"])
        self.caddy.write_bytes(b"# administrator update\n")
        self.request("caddy", "create", False, token=preview["token"])
        folder = self.caddy.parent / "reefssh.d"
        folder.mkdir()
        (folder / "old.caddy").write_bytes(b"keep")
        self.request("caddy", "preview", False)
        self.assertEqual(self.caddy.read_bytes(), b"# administrator update\n")
        self.run_service.assert_not_called()

    def test_validation_failure_restores_only_current_changes(self):
        for tool, path in [("nginx", self.nginx), ("caddy", self.caddy)]:
            with self.subTest(tool=tool):
                original = path.read_bytes()
                preview = self.request(tool, "preview")[0]
                self.run_service.return_value.returncode = 1
                self.request(tool, "create", False, token=preview["token"])
                self.assertEqual(path.read_bytes(), original)
                self.assertFalse(Path(preview["name"]).exists())
                self.assertFalse(Path(preview["name"]).parent.exists())

    def test_does_not_undo_an_external_edit(self):
        def administrator_changed_files(*args, **kwargs):
            main.write_bytes(b"# concurrent update\n")
            target.write_bytes(b"# external text")
            return SimpleNamespace(returncode=1)

        self.run_service.side_effect = administrator_changed_files
        for tool, main in [("nginx", self.nginx), ("caddy", self.caddy)]:
            with self.subTest(tool=tool):
                preview = self.request(tool, "preview")[0]
                target = Path(preview["name"])
                message = self.request(tool, "create", False, token=preview["token"])
                self.assertIn("未回滚", message)
                self.assertEqual(main.read_bytes(), b"# concurrent update\n")
                self.assertEqual(target.read_bytes(), b"# external text")

    def test_reload_always_validates_first(self):
        for tool, validation, reload_flag in [("nginx", "-t", "-s"), ("caddy", "validate", "reload")]:
            self.run_service.reset_mock()
            self.run_service.return_value.returncode = 1
            self.request(tool, "reload", False)
            self.assertEqual(self.run_service.call_count, 1)
            self.run_service.reset_mock()
            self.run_service.return_value.returncode = 0
            self.request(tool, "reload")
            self.assertEqual([c.args[0][1] for c in self.run_service.call_args_list], [validation, reload_flag])

    def test_bad_parameters_cannot_extend_config(self):
        for domain in ["", "-test", "../path", "x\n}", "foo;listen", "x y", "0.0.0.0", "a." * 127]:
            self.request("nginx", "preview", False, domain=domain)
        for upstream in ["bad", "bad:0", "001.0.0.1:2", "invalid$:123", "a:8\n#foo", "http://test:80"]:
            self.request("caddy", "preview", False, upstream=upstream)
        for port in [True, "80", 0, 65536, 10.5]:
            self.request("nginx", "preview", False, port=port)
        self.request("other", "list", False)
        self.assertFalse(json.loads(proxy.response("invalid base64"))["ok"])
        self.run_service.assert_not_called()

    def test_size_limits_before_and_after_json_escaping(self):
        self.nginx.write_bytes(b"x" * (proxy.FILE_LIMIT + 1))
        self.request("nginx", "list", False)
        self.nginx.write_bytes(b"# " + b"\x01" * 512)
        with mock.patch.object(proxy, "OUTPUT_LIMIT", 1024):
            self.request("nginx", "list", False)

    def test_external_links_are_excluded(self):
        folder = self.nginx.parent / "conf.d"
        folder.mkdir()
        outside = self.root / "elsewhere.conf"
        outside.write_bytes(b"do not expose")
        try:
            os.symlink(outside, folder / "linked.conf")
        except OSError:
            # Windows accounts without symlink privileges can still exercise
            # the resolved-path check without touching anything outside .build.
            linked = folder / "linked.conf"
            linked.write_bytes(b"not for display")
            resolve = Path.resolve
            with mock.patch.object(Path, "resolve", lambda p: outside if p == linked else resolve(p)):
                self.assertEqual(len(self.request("nginx", "list")), 1)
            return
        self.assertEqual(len(self.request("nginx", "list")), 1)

    def test_normal_nginx_defaults_are_visible(self):
        text = b"server_tokens off;\nhttp { include conf.d/*.conf; }\n"
        self.nginx.write_bytes(text)
        self.assertEqual(self.request("nginx", "list")[0]["content"], text.decode())

    def test_nginx_missing_binary_config_and_permission_errors_are_distinct(self):
        self.masters.return_value = []
        self.nginx.unlink()
        self.assertIn("未找到主配置", self.request("nginx", "list", False))
        self.binary.unlink()
        self.assertEqual(self.request("nginx", "list", False), "当前服务器未检测到Nginx")
        with mock.patch.object(Path, "lstat", side_effect=PermissionError):
            self.assertIn("权限不足", self.request("nginx", "list", False))
        self.nginx.mkdir()
        self.assertIn("常规文件", self.request("nginx", "list", False))
        self.run_service.assert_not_called()

    def test_nginx_panel_master_wins_and_site_includes_are_bounded(self):
        self.panel.mkdir()
        self.sites.mkdir()
        self.bt_binary.touch()
        self.masters.return_value = [(self.panel, self.bt_binary, True, "202")]
        main = self.panel / "nginx.conf"
        external = self.root / "elsewhere.conf"
        external.write_bytes(b"blocked")
        main.write_text("http { include %s/*.conf; include %s; }" % (
            self.sites.as_posix(), external.as_posix()), encoding="utf-8")
        (self.sites / "site.conf").write_bytes(b"server { include nested.conf; }")
        (self.panel / "nested.conf").write_bytes(b"blocked")
        (self.sites / "secret.conf").write_bytes(b"blocked")
        (self.sites / "other.conf").write_bytes(b"proxy_set_header Authorization blocked;")
        linked = self.sites / "linked.conf"
        linked.write_bytes(b"blocked")
        resolve = Path.resolve
        with mock.patch.object(Path, "resolve", lambda p: external if p == linked else resolve(p)):
            items = self.request("nginx", "list")
        self.assertEqual(items[0]["name"], str(main))
        self.assertEqual(len(items), 3)
        self.assertNotIn("blocked", str(items))
        for action in ("validate", "reload", "preview", "create"):
            self.assertIn("仅供查看", self.request("nginx", action, False))
        main.unlink()
        self.assertIn("未找到主配置", self.request("nginx", "list", False))
        self.run_service.assert_not_called()

    def test_nginx_fallback_is_read_only_and_cannot_escape_the_site_root(self):
        self.masters.return_value = []
        self.nginx.unlink()
        self.custom.mkdir()
        self.sites.mkdir()
        (self.sites / "site.conf").write_bytes(b"blocked")
        main = self.custom / "nginx.conf"
        main.write_text("http { include %s/*.conf; }" % self.sites.as_posix(), encoding="utf-8")
        items = self.request("nginx", "list")
        self.assertEqual([item["name"] for item in items], [str(main)])
        self.assertIn("仅供查看", self.request("nginx", "validate", False))
        self.run_service.assert_not_called()

    def test_nginx_master_paths_are_allowlisted(self):
        default = self.nginx.parent
        roots = [default, self.panel]
        self.assertEqual(proxy.master_config("nginx -g daemon on; master_process on;", default, roots),
                         (default, True))
        self.assertEqual(proxy.master_config("nginx -c " + str(self.panel / "nginx.conf"), default, roots),
                         (self.panel, False))
        self.assertEqual(proxy.master_config("nginx -c /tmp/other.conf", default, roots), (None, False))
        self.assertFalse(proxy.master_config("nginx -p /tmp/", default, roots)[1])
        self.assertEqual(proxy.master_config("nginx -p /tmp/ -c " + str(self.panel / "nginx.conf"), default, roots),
                         (self.panel, False))
        self.assertFalse(proxy.master_config("nginx -g pid /tmp/custom.pid;", default, roots)[1])

    def test_nginx_master_is_matched_by_executable_not_just_title(self):
        proc = self.root / "proc"
        master = proc / "108"
        master.mkdir(parents=True)
        (master / "comm").write_bytes(b"nginx\n")
        (master / "cmdline").write_bytes(b"nginx: master process nginx -g daemon on; master_process on;\0")
        scandir = os.scandir
        with mock.patch.object(os, "scandir", side_effect=lambda path: scandir(proc)), \
             mock.patch.object(os, "readlink", return_value=str(self.binary)), \
             mock.patch.object(Path, "samefile", return_value=True) as same:
            args = self.layouts, list(self.layouts.values())
            self.assertEqual(READ_MASTERS(*args), [(self.nginx.parent, self.binary, True, "108")])
            same.return_value = False
            self.assertIsNone(READ_MASTERS(*args))
            (master / "cmdline").write_bytes(b"nginx: worker process\0")
            self.assertEqual(READ_MASTERS(*args), [])
        self.run_service.assert_not_called()

    def test_nginx_unverified_or_changed_instance_never_writes(self):
        plan = self.request("nginx", "preview")[0]
        self.masters.return_value = [(*self.master[:3], "202")]
        self.assertIn("预览已失效", self.request("nginx", "create", False, token=plan["token"]))
        self.assertFalse(Path(plan["name"]).exists())
        self.masters.return_value = [self.master, self.master]
        self.assertIn("多个", self.request("nginx", "reload", False))
        self.masters.return_value = None
        self.assertIn("仅供查看", self.request("nginx", "validate", False))
        self.assertEqual(len(self.request("nginx", "list")), 1)
        self.masters.return_value = []
        self.assertIn("仅供查看", self.request("nginx", "reload", False))
        with mock.patch.object(proxy, "trusted_binary", return_value=False):
            self.assertIn("仅供查看", self.request("nginx", "preview", False))
        self.run_service.assert_not_called()


if __name__ == "__main__":
    unittest.main()
