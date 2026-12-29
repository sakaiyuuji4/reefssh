# ReefSSH 测试指南

所有命令都在项目根目录执行。运行 Cargo 命令前，先按[构建说明](../README.zh-CN.md#从源码构建)准备 Rust 工具链。主程序测试无需生产服务器、个人私钥或外部插件。测试脚本、临时密钥和样例连接不随客户端分发。

## 1. 单元测试与原生打包

Windows 和 macOS 使用同一条命令运行 Rust 单元测试。默认跳过标记为 `ignored` 的回环用例和五项需要独立插件集的便携版测试。

```sh
cargo test --release --locked
```

`native::tests::native_layout_without_window` 用真实渲染器检查 13 个界面，无需打开窗口。设置 `REEFSSH_RENDER_DIR` 为已存在的空目录后再单独运行该用例，可导出未编码的 RGBA 图像。进程、网络、命令和文件小窗口为 900 × 598，其他界面为 1440 × 908。离屏测试进程的内存不能代表完整桌面应用。

`native::tests::home_and_server_actions_hit_the_visible_controls` 在离屏界面模拟鼠标点击，覆盖欢迎页新建连接、右键管理、关闭菜单和单击服务器。调整首页布局时，应确认点击菜单外部不会同时连接下方的服务器。

Windows 在 PowerShell 中运行 `.\build-windows.ps1`，macOS 运行 `bash ./build-macos.sh`。脚本按目标架构检查客户端依赖树，确认使用 Iced 和 Alacritty，并校验安装包文件清单。Windows 安装器仅内嵌客户端、卸载工具、许可证和第三方声明。macOS 磁盘映像包含安装与卸载应用，安装应用内嵌双架构客户端。

重点回归项包括配置目录独占锁、已清除历史与主机指纹的保护、常见凭据过滤、命令记录开关、插件目录内容摘要、传输恢复信息与重试分类。Unix 文件权限测试需在相应系统上执行。SFTP 使用[项目内维护的依赖](../vendor/russh-sftp)，测试覆盖二进制句柄和目录读取。

## 2. 远端保存与 SSH/SFTP 回环

### Linux 文件保存

在 Linux 上用系统自带的 `sh` 和常用命令单独检查[保存脚本](../src/files/publish.sh)，无需启动 SSH 服务。

```sh
sh -n src/files/publish.sh
sh tests/safe_save_test.sh
```

[测试脚本](safe_save_test.sh)在临时目录中检查拼接、权限、慢磁盘心跳和断线恢复，并在交换前插入另一版本，核对实际换出的文件仍可恢复。首行会报告交换方式。`simulated` 只验证交互流程和备份逻辑，无法证明系统调用的原子性。手动打包工作流在 Ubuntu 上执行这两条命令，通过后才允许发布。

### SSH 和 SFTP 回环

可选的 FRP 测试需将 `REEFSSH_TEST_FRP_DIR` 设为含有可信 `frpc` 和 `frps` 的绝对目录。运行 `cargo test --release --locked frp -- --include-ignored --nocapture` 检查两个方向的启动、数据往返、速率和关闭。测试服务把监听限定在回环地址，使用隔离配置，不读取用户的 frp 配置。未指定目录时跳过真实进程测试，仍会检查慢速探测期间能否停止映射。指定目录后还会检查隐藏面板时映射仍能传输且暂停速率采样。

回环测试服务器使用 Node.js 和 `ssh2`。macOS 将 `npm.cmd` 换成 `npm`，先用 `mkdir -p .build` 创建目录。

```powershell
New-Item -ItemType Directory -Force .build | Out-Null
npm.cmd install --prefix .build --cache .build/npm --ignore-scripts --no-audit --no-fund --no-save ssh2@1.17.0
cargo test --release --locked integration_tests -- --ignored --nocapture
```

未准备便携插件时，请分别运行第 1 节单元测试和上面的回环测试。如果 Cargo 依赖已缓存，可将 `--offline` 加在 `--locked` 后。使用 `cargo test --release --locked integration_tests -- --ignored --list` 查看当前回环用例清单。

### 便携版独立插件

直接使用本仓库的 `plugins/`。测试从指定的程序路径推导同级插件目录，校验整套清单、视图和远端脚本的 SHA-256，不启动客户端或执行远端脚本。

```powershell
$env:REEFSSH_TEST_PORTABLE = Join-Path $PWD 'ReefSSH.exe'
cargo test --release --locked portable_ -- --ignored
```

macOS 可将 `REEFSSH_TEST_PORTABLE` 设为 `"$PWD/ReefSSH.app/Contents/MacOS/ReefSSH"`。同时准备好回环和插件后，用 `cargo test --release --locked -- --include-ignored` 运行全部测试。显式运行便携测试时，缺少环境变量、插件缺失或摘要不匹配都会失败。

GitHub Actions 直接测试同一提交中的 `plugins/`。Linux 使用模拟对象测试插件命令，Windows 和 macOS 验证界面、SSH 回环和插件加载。安装器仍只读取主程序及许可、卸载工具等指定文件。

Windows 下，回环测试用 `CREATE_NO_WINDOW` 启动 Node。只编译全部测试可用 `cargo test --release --locked --no-run`，不会运行 Node 或打开客户端。桌面联调会显示客户端窗口，应单独安排。

[回环测试](../src/integration_tests.rs)通过与桌面端相同的 JSON 接口驱动真实 SSH 通道。[本地测试服务](fixture.cjs)仅在 `127.0.0.1` 上监听随机端口，使用内存中的主机密钥、文件和模拟计数器，按预设场景响应命令。每个用例独立启动并关闭服务，临时客户端密钥和配置保存在 `.build/ssh-test-*`，正常结束后自动清理。依赖保留在 `.build` 供复用。

| 场景 | 重点检查 |
| --- | --- |
| 登录与信任 | 首次接受或拒绝主机指纹、主机换钥、密码与 Ed25519 登录、错误密码拒绝、选择记住密码与主动忘记、凭据隔离 |
| 终端与监控 | 中文回显、窗口尺寸、CPU 和网卡差分、按需加载进程参数、PID 复用、敏感参数遮盖 |
| 输出积压 | 界面停止确认输出时，仍能提交输入和调整终端尺寸。监控帧确认与终端输出确认独立 |
| 低负载 | 延后首次 SFTP 列表，后台和隐藏视图减少采集，切换视图后恢复 |
| 实时预览 | 模拟 `tail -F` 交接时写入、10 万行突发日志、跨批次 UTF-8、空文件轮换、同秒等长替换、路径短暂消失、暂停和恢复。检查拒绝执行或通道中断后 SFTP 的续读位置。运行 `cargo test --release --locked file_tail -- --include-ignored --nocapture` 查看批次数和读取量。 |
| 插件授权 | 未注册插件无法通过请求附带代码执行 |
| 编辑器 | 中文路径、空文件和多包写入、二进制拒绝、远端文件被替换、符号链接改向、写入确认丢失后超时及恢复浏览 |
| 安全保存 | 交换时出现并发写入、结果未知时保留备份、不支持交换时显式另存私有副本、乱序和短读、慢磁盘心跳 |
| SFTP 协议 | 连续打开文件 136 次后写回、重新打开及读取目录，覆盖非 UTF-8 句柄。检查过大数据包、分批列目录与提前停止读取 |
| 上传 | 文件夹中断和暂停后的续传、同名冲突保护、成功后才由临时文件改为目标文件名 |
| 下载 | 多选文件与目录、同名保护、按批限速、暂停继续、断开后手动恢复、读失败后从断点重试 |

用 `cargo test --release --locked integration_tests::safe_save -- --ignored --nocapture` 查看 1 MiB 样本的文件传输量。计数从提交编辑开始，仅统计携带数据的 SFTP 读写，不含预览、文件属性、SSH 命令与协议开销。副本测试让服务端收齐 4 个读取请求后逆序应答，首块只返回 153 字节。

回环环境不执行真实 Linux 采集脚本，不能代替发行版兼容性、真实网络延迟和服务器 CPU 测试。插件的 Shell、Node.js 和 Python 测试由独立插件仓库维护。

## 3. 原生桌面手动检查

在独立测试账户或虚拟机中分别核对 Windows 和 macOS 安装包。升级测试先用旧版卸载工具保留应用数据，再安装新版。检查连接列表和主机指纹能够恢复。另用空白测试账户验证全新安装。

- 检查空列表显示「欢迎来到 ReefSSH」、已有连接显示服务器列表、未添加目录时无内置插件。
- 检查服务器、插件和传输小窗的切换与收起，以及折叠侧栏、展开底栏后的位置，确保文件列表不被遮挡。
- 验证进程列和横向滚动、12,000 行虚拟滚动、50 字备注、筛选、保存和重启恢复。
- 验证命令栏全屏拦截、历史过滤与清除、命令组和执行目录。
- 检查中文路径编辑、未确认写入后保留草稿、多选下载、限速、暂停、低负载和退出后恢复文件浏览。

- 打开设置、切换面板和刷新监控时核对窗口尺寸。限速下载期间检查终端回显与监控刷新。
- 核对当前用户和所有用户的安装、提权和卸载流程。在隔离的测试账户里验证默认保留数据、主动删除需再次确认。
- Windows 卸载后若安装目录仍有 `plugins` 或个人文件，确认提示显示保留位置，移出后能原址重装。macOS 构建脚本用独立临时目录检查旧下载文件、未知记录和正常传输断点，清理测试入口不随安装包分发。
- 在隔离的发布测试仓库验证只有标签、缺一个附件的草稿和已发布版本三种重试状态。仅复用同一提交且摘要匹配的产物。标签冲突、额外附件、摘要不一致或分支已更新时应停止发布，不得移动标签或替换已有附件。

## 4. 监控性能基准

```sh
node tests/performance.cjs
```

[基准脚本](performance.cjs)为每个场景启动独立 Release 测试进程，测试低负载、后台、仅网络及 1,000、5,000、10,000 个模拟进程的侧栏、完整表和命令行视图。结果按行输出 JSON，耗时单位为微秒，Windows 另报告测试进程工作集峰值。运行仅需 Rust 和 Node.js，无需 SSH 服务或 npm 测试依赖。

[服务器负载报告](../docs/server-load.zh-CN.md)列出采样正文、发往界面的数据量、客户端处理时间和 5 Mbps 出口估算。基准不计界面绘制、网络和真实服务器执行时间。
