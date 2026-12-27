# ReefSSH

**English** · [简体中文](README.zh-CN.md)　|　[Download](#download-and-launch) · [Plugins](#external-plugins) · [Build](#build-from-source)

[![Build](https://github.com/sakaiyuuji4/reefssh/actions/workflows/package.yml/badge.svg?branch=main)](https://github.com/sakaiyuuji4/reefssh/actions/workflows/package.yml)
[![GitHub Stars](https://img.shields.io/github/stars/sakaiyuuji4/reefssh?style=flat&logo=github&label=Stars&color=e3a008)](https://github.com/sakaiyuuji4/reefssh/stargazers)
[![GitHub Forks](https://img.shields.io/github/forks/sakaiyuuji4/reefssh?style=flat&logo=github&label=Forks&color=1877ed)](https://github.com/sakaiyuuji4/reefssh/forks)
[![MIT License](https://img.shields.io/badge/License-MIT-0c9883)](LICENSE)

ReefSSH is a **Windows and macOS SSH client for Linux servers**. Use a terminal and SFTP in one window. Inspect CPU and memory use per process, disk space, and traffic on each network interface. The desktop interface is currently in Simplified Chinese.

**Native development build.** The current source uses [Iced](https://github.com/iced-rs/iced) for the interface and [Alacritty](https://github.com/alacritty/alacritty) for terminal emulation. The Rust client handles SSH, host verification, file transfers and Linux metrics without a browser runtime. Monitoring needs no server agent.

![Native ReefSSH terminal, monitor and SFTP browser rendered with sample data](docs/native.png)

The native build above is available [from source](#build-from-source). The published v0.3.0 installers use xterm.js with WebView2 on Windows and WKWebView on macOS. The download instructions and [original interface](docs/files.png) describe that release. Native controls and shortcuts may differ.

## Download and launch

Download the installers from [Releases](https://github.com/sakaiyuuji4/reefssh/releases/latest). The filenames below use v0.3.0 as an example. For a specific commit, open the matching [Actions run](https://github.com/sakaiyuuji4/reefssh/actions/workflows/package.yml) and look under **Artifacts**. Local builds and workflow artifacts omit the version number. See [Build from source](#build-from-source) for local builds.

| Platform | Installer | Install location |
| --- | --- | --- |
| Windows x64 | `ReefSSH-v0.3.0-Windows-x64-Setup.exe` | The default installs for your account inside your user profile. All-user installations require UAC approval and a directory under `Program Files` or `Program Files (x86)` on a local fixed drive. Browse to a parent such as `C:\Program Files` or `D:\Program Files` to append the `ReefSSH` subfolder. Requires the Microsoft Edge WebView2 Runtime. |
| macOS 13+ · Apple silicon and Intel | `ReefSSH-v0.3.0-macOS-universal.dmg` | Open the disk image and run `安装 ReefSSH.app`. The default is `~/Applications`, with custom paths inside your home folder. All-user installs require administrator privileges and use `/Applications` or `/Volumes/<volume>/Applications`, including their subfolders. |

Both installers let you open ReefSSH when installation finishes. Neither has a verified publisher signature. The macOS build uses ad hoc signing and has no Apple notarization. Verify the build source before running it. If the release lists SHA-256 digests, compare your file using `Get-FileHash .\ReefSSH-v0.3.0-Windows-x64-Setup.exe -Algorithm SHA256` in PowerShell or `shasum -a 256 ReefSSH-v0.3.0-macOS-universal.dmg` in Terminal.

**Reinstalling?** Uninstall the old version first and keep your data to preserve settings.

**Uninstall** using Windows Settings or the Windows uninstaller, or open `卸载 ReefSSH.app` in the macOS disk image. Both keep [local data](#local-data) by default. Removing data takes a second confirmation and affects only the current account. Downloads and external plugin directories are left in place.

### First connection

1. Start from **欢迎来到 ReefSSH** if your server list is empty and choose **新建 SSH 连接**. Subsequent launches show [your saved Linux servers](docs/home.png) with their names, addresses, and usernames. The installer contains no test servers, saved profiles, credentials, or plugins.
2. Enter a name, host or IP address, SSH port (default `22`), and Linux username. Use a password or a local private key. **保存连接** saves the profile. To store an encrypted password after successful authentication, opt in to **记住密码** here or at the next password prompt. Private key contents and passphrases are never saved.
3. Verify the server fingerprint through a trusted channel before accepting it. If the key changes, ReefSSH shows both fingerprints so you can investigate.
4. Click a saved server to connect in the current quick-connect tab. Right-click to edit or remove it. The folder button opens a compact server list. Use **+** to start another session alongside the current one.
5. Idle tabs close immediately. An active transfer or foreground program prompts for confirmation. With a custom shell prompt or limited process visibility, detection can be approximate. Drag a divider to resize a pane, or double-click it to restore the default.

## Monitoring

Click **更多** beside the process list to open the task manager. Select a process for its full command line, parent PID, threads, memory, and runtime.

- Sort by any visible column. Right-click a heading to select from 21 fields, including RSS, virtual memory, priority, nice value, CPU time, CPU core, UID, process group, and page faults. Scroll horizontally to see more columns. Each table saves its own column selection.
- Filter by name, PID, user, state, note, or loaded command line. Save a local note of up to 50 characters with Enter or Ctrl+S. The note follows that process across reconnects until the process restarts.
- Select an interface for a live graph, compare rates and totals across interfaces, or click a disk mount to open it in the file browser.
- **Low-load mode (低负载)** applies to all sessions. It keeps the terminal and current transfers available, defers new file browser sessions, and replaces regular monitoring with one short load-average check per connection every 30 seconds. Toggle it off to restore the panels.
- **Terminal scrollback** in v0.3.0 keeps up to 7,000 lines per tab.

![Process details and local notes](docs/tasks.png)

Regular monitoring requires SSH command execution, Linux `/proc`, `sh`, `awk`, and `df`. Foreground sampling defaults to two seconds and can be set to 1–30 seconds. Rates need two samples. A process using one logical core registers as 100% CPU. Background sessions and sessions with no visible monitor check the load average at most once every 15 seconds.

**On a 5 Mbps link**, try low-load mode for terminal work. With 260 processes, 22 interfaces, and 20 mounts, a two-second sidebar refresh costs an estimated 1.5% of outbound bandwidth before protocol overhead. A Windows Release benchmark processed a synthetic 32-byte low-load response in about 1–2 µs. This measures client processing only. See the [benchmark, bandwidth estimates, and limitations](docs/server-load.zh-CN.md) (Chinese). Set download limits separately to leave room for other traffic.

## SFTP and file transfers

Double-click folders to browse. Press Alt+D to enter a path. Double-click a UTF-8 text file up to 2 MiB to edit it in memory and press Ctrl+S to write it back. ReefSSH checks for conflicts before writing and reopens the original path to verify the result. If the path changes or a write goes unacknowledged for 12 seconds, copy your draft, reconnect if needed, and verify the remote contents. In-place edits can leave partial data after interruption.

| Action | How it works |
| --- | --- |
| Browse | Dimmed folders have not been read. Click a folder to load it. Only folders with known subfolders have an arrow. |
| Preview | Right-click a UTF-8 file and choose **预览**. Read from the top or bottom in ten-line pages, bounded by the file size when the mode opens. Live preview starts with the last 20 lines and checks for changes about once per second. Pause or close it to stop polling. |
| Move | Drag between the tree and list, or within either pane. Check the destination and confirm. A conflict stops the batch without undoing earlier moves. Cross-filesystem moves may be refused. |
| Manage | Right-click to create files or folders, copy paths, refresh, rename or edit permissions. In the list, press F2 or click a selected name again after a pause. Permission changes apply only to the selected item and preserve special bits. |
| Download | Select files and folders together with Ctrl or Command, or select a range with Shift. The default folder is `ReefSSH` under the system Downloads directory. Choose another folder under **设置 → 下载目录**. New items receive numbered names on conflicts. On macOS the destination must support hard links. |
| Upload | Navigate to the destination, then use **上传** for files or its dropdown for folders. Existing remote files and folders are never silently replaced or merged. |
| Limit speed | Set a default in KiB/s in Settings. For one download, click **限速** on its row, enter a value in KiB/s or MiB/s and click **应用**. Zero means unlimited. Uploads are unaffected. |
| Pause or retry | Click the transfer icon or progress text to open the panel in the terminal's lower-right corner, above the file list. Pause, resume or retry there. Press Esc or click outside to dismiss it while transfers continue. Transient errors get up to three retries by default. Choose 0–6 in settings. |
| Recover | Reconnect to the same account, endpoint, and verified host key, review the waiting task, and choose **继续**. A restart never triggers an automatic login or upload. |

Directory browsing uses bounded batches and a limited tree cache. A listing stops at 50,000 entries or the 16 MiB metadata budget. Independent files can transfer in parallel. A single file uses sequential blocks. Folder transfers skip links and special files, with a limit of 100,000 entries and 128 directory levels per batch. Owners are numeric UID/GID and timestamps use local time.

Uploads write to a temporary file first and rename it after successful completion. Keep the source and `.reefssh-*.part` files intact for recovery. Resuming checks metadata, length, and selected byte ranges. Sampling cannot detect every possible change. If validation fails, inspect the files and start a fresh task. Removing a record keeps completed and partial files. The text editor saves in place outside the transfer queue.

## Commands

The [commands pane](docs/groups.png) separates command-bar history from saved groups. Save up to 100 groups per connection with an optional working directory and 8,192 bytes of commands per group. Each group runs in a separate `sh` and leaves the interactive shell’s directory unchanged. Failure to enter the requested directory stops the group.

**Only send commands at an idle shell prompt.** The command bar, history, and saved groups block execution when a full-screen terminal app is detected. Other programs may still be waiting for input.

## External plugins

ReefSSH ships with the terminal, monitoring, file browser, and commands. The five plugins below are maintained in a separate source repository. Obtain the plugin folders separately and keep them on your computer.

**Native development builds** use plugin API 2. Each folder contains `plugin.json` with `"api": 2`, a declarative `view.json`, and `remote.py`. The native renderer does not execute JavaScript views. Use a plugin version that matches your client.

**For v0.3.0**

1. Connect to a server and turn off **低负载**. Choose **＋ → 选择插件目录** in the lower pane.
2. Select one plugin folder containing `plugin.json`, `view.js`, `view.css`, and `remote.py`, or select its parent to load up to 32 plugins together. For example, `D:\plugin\docker` loads Docker alone, while `D:\plugin` loads all plugins directly under it.
3. Verify the source, path, plugin names, and SHA-256 digest. Confirm trust and click **添加** for the desired tab. Removing a tab leaves the service running.
4. After editing plugin files, select the directory again and confirm trust. Restart ReefSSH when replacing the active directory or choosing **断开目录** to disconnect it.

**In v0.3.0, plugin scripts have full access to the app’s UI, terminal contents, connection details, and remote sessions.** In both editions, the plugins below run Python 3 over SSH under your login account. They require the corresponding tools in the non-interactive shell. The digest detects changes but cannot authenticate the author. Only use reviewed code in a directory writable by trusted users.

| Plugin | Use |
| --- | --- |
| PM2 | List and control existing projects, check paths, restarts, memory, and CPU. Requires `pm2`, `node`, and a running PM2 daemon. |
| Docker | Inspect and control containers. Right-click a container and choose **查看日志** for the latest 200 lines by default. Log output is capped at 256 KiB and may contain secrets. Requires Docker CLI access. |
| Nginx | Switch between `/etc/nginx/nginx.conf` and supported `include` files. New sites require a directory enabled in the `http` context. |
| Caddy | Switch between `/etc/caddy/Caddyfile` and supported `import` files. Review any proposed addition to the main file. |
| firewalld | Inspect zones, services, and runtime TCP/UDP rules. Click **监控** to see inbound and outbound traffic, available process names, and PIDs per local port. Requires `firewall-cmd` and `ss`. |

**HTTP proxies** · Choose **＋** inside Nginx or Caddy, enter the domain, listening port, and upstream, and review the proposed changes. The plugin validates the configuration and attempts rollback on failure. A separate reload applies all pending disk changes. Set up DNS and TLS separately.

**Port monitoring** · Traffic is host-wide. Zone selection affects rules only. Full TCP/UDP estimates require `ip` and `CAP_NET_RAW`. The fallback estimates ongoing TCP connections from socket counters. A dash means unavailable. Visibility of other users’ processes depends on permissions. Stop monitoring when finished.

## Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| Ctrl+Shift+C / Ctrl+Shift+V | Copy / paste |
| Ctrl+Shift+F | Search terminal scrollback |
| Ctrl+Shift+O | Toggle the server list |
| Alt+H / Alt+D | Search command history / edit remote path |
| F11 | Focus the terminal |

On macOS, Ctrl means Control and Alt means Option. Toolbar buttons are also available.

## Local data

| Build | Data directory |
| --- | --- |
| Windows installer | `%LOCALAPPDATA%\ReefSSH` |
| Windows development executable | `HarborData\` beside `dist\ReefSSH.exe` |
| macOS | `~/Library/Application Support/ReefSSH/` |

Keep the entire data folder private. A single instance holds the configuration lock for that folder. Open another tab in the existing window to avoid conflicts.

- `connections.json` stores profiles, trusted host keys, preferences, notes, and saved groups. Recovery records in `transfers/` contain local and remote paths. Do not distribute these files.
- Notes and groups are plain text. History is session-only by default. Opt in to save up to 200 command-bar entries per connection, or start a command with a space to skip local history. Disabling persistent history clears its saved entries. The client skips common credentials in curl, MySQL, and authenticated URLs, but filters can miss secrets. Keep credentials out of saved commands.
- History writes are batched. On macOS, the app restricts configuration and new download temporary files to the current account.
- Process arguments are fetched only for a visible command-line column or the task manager. Access depends on server permissions. Some common secrets are masked, but others can remain visible.
- Saved passwords are bound to the endpoint, username and verified SSH host key. Windows uses per-user [DPAPI](https://learn.microsoft.com/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata). macOS keeps an AES-256-GCM key in [Keychain](https://developer.apple.com/documentation/security/keychain-services). Only ciphertext is stored in `connections.json`. Someone with access to your unlocked desktop may be able to use the connection.
- Right-click a profile and choose **忘记密码** to forget the password. Changing the endpoint, username, authentication method or trusted host key clears the old password. Renaming a profile keeps it. A rejected saved password is removed before another prompt.
- Authentication supports passwords and private keys. Jump hosts and interactive MFA are not yet supported.

## Build from source

Use stable Rust with Cargo. The native client builds from `src/native/` with Iced’s tiny-skia renderer. It does not require a browser runtime or a frontend development server. The development default for new terminals is 3,000 scrollback lines.

### Windows x64

In PowerShell, use the MSVC toolchain with the C++ build tools, or the GNU toolchain with MinGW-w64 GCC and windres. The installer build uses `csc.exe` from .NET Framework 4.

```powershell
.\build-windows.ps1
.\dist\ReefSSH-Windows-x64-Setup.exe
```

For a development run, open `.\dist\ReefSSH.exe`. Distribute only the installer.

### macOS universal

Install Xcode Command Line Tools, Python 3, and Rust via rustup.

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
bash ./build-macos.sh
open dist/ReefSSH-macOS-universal.dmg
```

### Tests and packaging

Run `cargo test --release --locked` for unit tests. The [test guide in Chinese](tests/README.md) covers SSH/SFTP loopback, stalled transfers, opaque binary handles, terminal input under load, plugin authorization, manual desktop checks, and the monitor benchmark.

Start the [packaging workflow](.github/workflows/package.yml) manually from **Actions → Package ReefSSH → Run workflow**. Branch and tag pushes skip packaging. It tests on Windows x64 and Apple silicon by default. Select `intel` to test on an Intel Mac. Both Mac runners build and verify the same universal package.

**For maintainers** · Publishing requires a manual run on `main` with `publish` enabled. Both builds must pass and match their SHA-256 digests. The workflow creates a new `vX.Y.Z` tag from the version in `Cargo.toml` and publishes both installers. Use an unused version and keep `main` on the tested commit until publication finishes.

## License

[MIT](LICENSE). See [third-party notices](THIRD-PARTY-NOTICES.txt) for the native build. For v0.3.0, use the notices included with that installer.
