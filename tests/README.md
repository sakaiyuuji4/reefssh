# ReefSSH 测试指南

所有命令都在项目根目录执行。先按[构建说明](../README.zh-CN.md#从源码构建)准备 Rust 工具链。主程序测试无需生产服务器、个人私钥或外部插件。测试脚本、临时密钥和样例连接不随客户端分发。

## 1. 单元测试与界面语法

Windows 上先构建客户端，并让测试程序能找到 GNU 工具链使用的 WebView2 加载器。以下 PowerShell 设置仅影响当前终端。

```powershell
.\build-windows.ps1
$env:PATH = "$PWD\dist;$env:PATH"
cargo test --release --locked
.\tests\check-ui.ps1
```

macOS 可直接运行 `cargo test --release --locked`。界面和脚本语法检查需要 Node.js。常规 Rust 测试会跳过标记为 `ignored` 的回环用例。

重点回归项包括配置目录独占锁、已清除历史与主机指纹的保护、常见凭据过滤、命令记录开关、插件目录内容摘要、传输恢复信息与重试分类。Unix 文件权限测试需在相应系统上执行。SFTP 使用[项目内维护的依赖](../vendor/russh-sftp)，测试覆盖二进制句柄和目录读取。

## 2. SSH 和 SFTP 回环

安装 Node.js 和 npm 后运行以下命令。`ssh2` 用于测试服务器，`playwright-core` 用于下一节 Windows 桌面测试。仅跑回环时可省去后者。macOS 将 `npm.cmd` 换成 `npm`，先用 `mkdir -p .build` 创建目录。

```powershell
New-Item -ItemType Directory -Force .build | Out-Null
npm.cmd install --prefix .build --cache .build/npm --ignore-scripts --no-audit --no-fund --no-save ssh2@1.17.0 playwright-core@1.56.1
cargo test --release --locked integration_tests -- --ignored --nocapture
```

同时运行单元测试和回环用例可用 `cargo test --release --locked -- --include-ignored`。如果 Cargo 依赖已缓存，可将 `--offline` 加在 `--locked` 后。使用 `cargo test --release --locked integration_tests -- --ignored --list` 查看当前回环用例清单。

Windows 下，回环测试用 `CREATE_NO_WINDOW` 启动 Node，界面语法检查也在单个无控制台进程中完成。只编译全部测试可用 `cargo test --release --locked --no-run`，不会运行 Node 或打开客户端。桌面联调会显示客户端窗口，应单独安排。

[回环测试](../src/integration_tests.rs)通过与桌面端相同的 JSON 接口驱动真实 SSH 通道。[本地测试服务](fixture.cjs)仅在 `127.0.0.1` 上监听随机端口，使用内存中的主机密钥、文件和模拟计数器，按预设场景响应命令。每个用例独立启动并关闭服务，临时客户端密钥和配置保存在 `.build/ssh-test-*`，正常结束后自动清理。依赖保留在 `.build` 供复用。

| 场景 | 重点检查 |
| --- | --- |
| 登录与信任 | 首次接受或拒绝主机指纹、主机换钥、密码与 Ed25519 登录、错误密码拒绝、选择记住密码与主动忘记、凭据隔离 |
| 终端与监控 | 中文回显、窗口尺寸、CPU 和网卡差分、按需加载进程参数、PID 复用、敏感参数遮盖 |
| 输出积压 | 界面停止确认输出时，仍能提交输入和调整终端尺寸。监控帧确认与终端输出确认独立 |
| 低负载 | 延后首次 SFTP 列表，后台和隐藏视图减少采集，切换视图后恢复 |
| 插件授权 | 未注册插件无法通过请求附带代码执行 |
| 编辑器 | 中文路径、空文件和多包写入、二进制拒绝、远端文件被替换、符号链接改向、写入确认丢失后超时及恢复浏览 |
| SFTP 协议 | 连续打开文件 136 次后写回、重新打开及读取目录，覆盖非 UTF-8 句柄。检查过大数据包、分批列目录与提前停止读取 |
| 上传 | 文件夹中断和暂停后的续传、同名冲突保护、成功后才由临时文件改为目标文件名 |
| 下载 | 多选文件与目录、同名保护、按批限速、暂停继续、断开后手动恢复、读失败后从断点重试 |

回环环境不执行真实 Linux 采集脚本，不能代替发行版兼容性、真实网络延迟和服务器 CPU 测试。插件的 Python 和交互测试由独立插件仓库维护。

## 3. Windows 桌面联调

完成前两节的构建与依赖安装后，在有图形桌面和 WebView2 运行时的 Windows 上执行以下命令。

```powershell
node tests/desktop.cjs
```

[桌面脚本](desktop.cjs)把 `dist\ReefSSH.exe` 及所需加载器复制到 `.build/desktop-*`。测试副本使用独立 `HarborData` 和下载目录。WebView2 的调试端口仅绑定回环地址。测试会打开窗口，使用本地测试服务登录并重启副本。

- 检查空列表显示「欢迎来到 ReefSSH」、已有连接显示服务器列表、未添加目录时无内置插件。
- 检查服务器、插件和传输小窗的切换与收起，以及折叠侧栏、展开底栏后的位置，确保文件列表不被遮挡。
- 验证进程列和横向滚动、12,000 行虚拟滚动、50 字备注、筛选、保存和重启恢复。
- 验证命令栏全屏拦截、历史过滤与清除、命令组和执行目录。
- 检查中文路径编辑、未确认写入后保留草稿、多选下载、限速、暂停、低负载和退出后恢复文件浏览。

测试期间不主动缩放窗口。脚本会核对打开设置、切换面板和刷新监控时的窗口尺寸，并在限速下载期间检查终端回显与监控刷新。截图与测试配置保留在脚本打印的临时目录，测试进程结束后可清理该目录。系统级安装、卸载、提权和真实服务器上的插件操作需另行验证。

## 4. 监控性能基准

```sh
node tests/performance.cjs
```

[基准脚本](performance.cjs)为每个场景启动独立 Release 测试进程，测试低负载、后台、仅网络及 1,000、5,000、10,000 个模拟进程的侧栏、完整表和命令行视图。结果按行输出 JSON，耗时单位为微秒，Windows 另报告测试进程工作集峰值。运行仅需 Rust 和 Node.js，Windows GNU 构建需先生成 `dist` 内的加载器。无需 SSH 服务或 npm 测试依赖。

[服务器负载报告](../docs/server-load.zh-CN.md)列出采样正文、发往界面的数据量、客户端处理时间和 5 Mbps 出口估算。基准不计 WebView 绘制、网络和真实服务器执行时间。
