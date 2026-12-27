# SSH 和 SFTP 回环测试

常规 `cargo test --locked` 会跳过这六个测试。运行回环测试需要项目的 Rust 编译环境、Node.js 和 npm。已在 Node.js 24 上验证测试服务。

在项目根目录打开 PowerShell，先将 Node 测试依赖安装到项目内。

```powershell
New-Item -ItemType Directory -Force .build | Out-Null
npm.cmd install --prefix .build --cache .build/npm --ignore-scripts --no-audit --no-fund --no-save ssh2@1.17.0 playwright-core@1.56.1
```

然后执行以下命令。如果 Rust 依赖都已下载，可加上 `--offline`。

```powershell
cargo test --locked integration_tests -- --ignored --nocapture
```

每个测试都会在 `127.0.0.1` 的随机可用端口启动独立服务，结束时关闭服务。测试只连接自己启动的服务，不使用现有服务器地址、连接配置和个人私钥。主机密钥只存在于内存，测试用户的 Ed25519 私钥与独立连接配置放在 `.build/ssh-test-*`，测试退出时自动清理。测试依赖保留在 `.build`，便于重复运行。

| 测试名 | 覆盖范围 |
| --- | --- |
| `first_contact_and_host_key_change` | 首次拒绝和信任、同地址更换主机密钥、拒绝后保留旧指纹、接受后记住新指纹 |
| `password_and_ed25519_login` | 正确密码、错误密码拒绝、临时 Ed25519 私钥登录 |
| `pty_resize_and_monitoring` | 交互终端收发、调整尺寸、中文回显、两次采样的 CPU 和不同网卡速率、终端退出 |
| `process_view_loads_arguments_only_on_demand` | 进程详情开关、PID 复用、父进程、运行时长、线程、常驻及虚拟内存、中文命令行、敏感参数隐藏、不写入连接配置 |
| `component_actions_and_stale_targets` | PM2 和 Docker 的列表、停止、启动和重启，刷新后状态一致，目标名称或 ID 不匹配时拒绝操作，其他条目保持不变 |
| `sftp_unicode_and_conflicting_edits` | 目录和权限、中文带空格路径、新建目录、二进制文件拒绝编辑、缩短和清空文件、多包写入、旧版本保存冲突 |

测试通过桌面程序的 `Hub` 发送 JSON 请求，使用真实 SSH 通道。终端按预设命令返回结果，采样数据来自固定格式的模拟计数器，SFTP 文件存在内存中。组件测试只在内存里更新模拟的 `api` 进程和 `web` 容器，无需安装或运行 PM2、Docker。测试不执行收到的系统命令，不验证真实 Linux 发行版上的采样脚本、组件命令或桌面文件选择框。
## Windows 桌面联调

先运行构建脚本，确认 `dist/ReefSSH.exe` 已生成。按上面的方法安装测试依赖，再在项目根目录执行 `node tests/desktop.cjs`。

测试把程序和加载器复制到 `.build/desktop-*`，只让这份副本的 WebView2 在回环地址使用随机调试端口。它会打开测试窗口、创建独立配置并启动上述 SSH 测试服务。不会加载正式客户端的连接数据。测试内容包括快速连接与重启恢复、选择和排序进程列、长列表虚拟滚动、备注字数和筛选、命令组、PM2 与 Docker 操作确认以及中文文件的 SFTP 编辑。窗口截图和测试配置保留在这次测试的临时目录中，测试进程退出后可删除。

PM2、Docker 的回环用例在内存中模拟应用和容器状态，不会启动、停止或重启任何真实服务。
