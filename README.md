# ReefSSH

**English** · [简体中文](README.zh-CN.md)　|　[Download](#download-and-launch) · [Language](#interface-language) · [Plugins](#external-plugins) · [Build](#build-from-source)

[![Build](https://github.com/sakaiyuuji4/reefssh/actions/workflows/package.yml/badge.svg?branch=main)](https://github.com/sakaiyuuji4/reefssh/actions/workflows/package.yml)
[![GitHub Stars](https://img.shields.io/github/stars/sakaiyuuji4/reefssh?style=flat&logo=github&label=Stars&color=e3a008)](https://github.com/sakaiyuuji4/reefssh/stargazers)
[![GitHub Forks](https://img.shields.io/github/forks/sakaiyuuji4/reefssh?style=flat&logo=github&label=Forks&color=1877ed)](https://github.com/sakaiyuuji4/reefssh/forks)
[![MIT License](https://img.shields.io/badge/License-MIT-0c9883)](LICENSE)

ReefSSH is an SSH client for **Windows and macOS**. Connect to a Linux server to run commands, edit files over SFTP, and check processes, disk space, and network traffic in the same window.

The native Rust client uses [Iced](https://github.com/iced-rs/iced) for the interface and [Alacritty](https://github.com/alacritty/alacritty) for terminal emulation. It runs without a browser engine and monitors Linux through SSH without installing a server agent.

![ReefSSH in English with the terminal, system monitor, and SFTP browser showing sample data](docs/native.en.png)

## Interface language

ReefSSH **v0.6.0** adds bidirectional FRP port mapping, live log streaming and log level colors. It also improves Chinese text rendering and file renaming. [Changelog in Chinese](CHANGELOG.md)

The default is Simplified Chinese. Click the gear in the upper-right corner to open **Settings**. In the **Language** row at the top, choose **English**, then click the blue **Save** button at the bottom right. The interface switches immediately and remembers your choice. Server output and plugin content stay in their original languages.

## Download and launch

Get the installer for your system from [GitHub Releases](https://github.com/sakaiyuuji4/reefssh/releases/latest). The filenames below are examples for v0.6.0. To download a build for a specific commit, sign in to GitHub, open the matching [workflow run](https://github.com/sakaiyuuji4/reefssh/actions/workflows/package.yml), and look under **Artifacts**. Starting in v0.5.1, workflow downloads include the version in the filename. [Local builds](#build-from-source) keep the shorter names.

| Platform | Installer | Install location |
| --- | --- | --- |
| Windows x64 | `ReefSSH-v0.6.0-Windows-x64-Setup.exe` | The default installs for your account inside your user profile. All-user installations require UAC approval and a directory under `Program Files` or `Program Files (x86)` on a local fixed drive. Browse to a parent such as `C:\Program Files` or `D:\Program Files` to append the `ReefSSH` subfolder. |
| macOS 13+ · Apple silicon and Intel | `ReefSSH-v0.6.0-macOS-universal.dmg` | Open the disk image and launch the installer inside. The default is `~/Applications`, with custom paths inside your home folder. All-user installs require administrator privileges and use `/Applications` or `/Volumes/<volume>/Applications`, including their subfolders. |

Both installers let you open ReefSSH when installation finishes. Neither has a verified publisher signature. The macOS build uses ad hoc signing and has no Apple notarization. Verify the build source before running it. If the release lists SHA-256 digests, compare your file using `Get-FileHash .\ReefSSH-v0.6.0-Windows-x64-Setup.exe -Algorithm SHA256` in PowerShell or `shasum -a 256 ReefSSH-v0.6.0-macOS-universal.dmg` in Terminal.

**Upgrading** from v0.5.2 or earlier? Quit ReefSSH and open the new installer. Confirm the detected location and scope, or select the original location if your custom path was missed. Settings and external plugins are preserved. Windows Setup installs separately from portable copies.

From v0.5.3 onward, select **Check for updates** in Settings. ReefSSH checks stable GitHub releases using the system curl. When available, a smaller matching delta reconstructs the installer locally with digest verification. If a delta is unavailable or fails, you can choose the full package. Confirm before quitting. On macOS, run the installer inside the disk image that opens.

**Uninstall** using Windows Settings or the Windows uninstaller, or run the uninstaller included in the macOS disk image. Both keep [local data](#local-data) by default. Removing data takes a second confirmation and affects only the current account. Downloads and external plugin directories are left in place. To reinstall into the same Windows folder, move any remaining files such as `plugins` out first, then move them back after installation.

## First connection

1. Choose **New SSH connection** on the welcome screen. If you already have saved servers, choose **New connection** to the right of **Linux servers** on the Quick connect page. Installers include no test servers, profiles, credentials, or plugins.
2. Enter a name, host or IP address, SSH port (default `22`), and Linux username. Omit protocol prefixes.
3. Choose **Password**, **Private key**, **SSH Agent** or **Interactive**. Select **Save connection** to keep the profile and authentication method. To remember a password after a successful login, select **Save encrypted password**.
4. Verify the server fingerprint through a trusted channel before accepting it. If the key changes, ReefSSH shows both fingerprints so you can investigate.
5. Click a server to connect in the current **Quick connect** tab. Right-click to edit or remove the profile. The folder button opens **Server list**. Use **+** to open a new tab and keep the current session.
6. Closing an idle tab disconnects immediately. ReefSSH asks for confirmation if it detects a foreground program or active transfer. Custom shell prompts and limited process visibility can affect detection. Drag a divider to resize a pane.

**Server tabs in the [source build](#build-from-source)** · Right-click a tab and choose **Duplicate tab** to open a separate SSH session on the same server. **Disconnect** keeps the tab and its terminal output. **Connect** becomes available after disconnection. **Close other tabs** keeps the tab you right-clicked. **Close all tabs** returns to Quick connect without quitting ReefSSH.

**Split terminal** · With two connected tabs, right-click the second tab and select **Split terminal**. Click a pane to direct input to that session. **Exit split** keeps both sessions open.

### Authentication

Right-click a server and choose **Edit** to change how it connects. Existing profiles keep their original password or private key setting.

When creating or editing a connection, enter or choose a group and optionally pick one of five colors. Quick Connect lists servers by group. Search by group name in the server list.

| Method | What to use |
| --- | --- |
| Password | Your SSH account password. Only this method offers encrypted password storage. |
| Private key | A local key file and its passphrase if required. Only the file path is saved. |
| SSH Agent | A key already loaded in the Windows OpenSSH Authentication Agent or the agent at `SSH_AUTH_SOCK` on macOS. ReefSSH tries up to five identities in agent order without forwarding the agent. |
| Interactive | Choose this for servers that use SSH keyboard-interactive prompts for passwords or one-time codes. Responses are masked and never saved. |

Auto-reconnect is on by default in Settings. After a network drop, saved profiles can retry with a saved password, an unlocked key file or SSH Agent after 2, 4, 8, 16 and 30 seconds. Cancel at any time. Manual exits, credential prompts, host key changes and unsaved edits stop retries. Commands and mappings do not restart automatically.

### Saved passwords

ReefSSH verifies the host key before using a password saved for the host, port, and username. Right-click a profile and choose **Forget password** to clear it without closing the session. Changing the endpoint, username, authentication method, or trusted host key clears the old password. Renaming a profile keeps it. If the server rejects a saved password, ReefSSH clears it and asks again.

Only encrypted passwords go into `connections.json`. Windows uses per-user [DPAPI](https://learn.microsoft.com/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata). macOS keeps an AES-256-GCM key in [Keychain](https://developer.apple.com/documentation/security/keychain-services). Keep the configuration private. Anyone with access to your unlocked desktop may be able to connect.

## Monitoring

Click **More** next to **Processes** to open **Process Manager**. Select a process to inspect its full command line, parent PID, threads, memory, and runtime.

- Right-click a process and choose **Stop task**. After confirmation, ReefSSH checks its PID and start time and sends `SIGTERM` as the current user. The process may take time to exit or ignore the signal.
- Click a column heading to sort, then click again to reverse the order. Right-click a heading or choose **Columns** to show or hide fields. Each table remembers its own settings. Scroll horizontally to see additional columns.
- Pick from 21 fields including RSS, virtual memory, CPU time, priority, nice value, CPU core, UID, process group, and page faults. Search by name, PID, user, note, or loaded command line. Filter by state or use **Pause** to stop refreshing.
- Enter a local note of up to 50 characters and press Enter or click **Save**. To remove it, clear the field and save. Reconnecting keeps the note for the same process. A restarted process needs a new note.
- Select an interface in the sidebar for a live graph. Compare rates and totals under **Network**. Click a disk mount to open it in **Files**.

Regular monitoring requires SSH command execution, Linux `/proc`, `sh`, `awk`, and `df`. Foreground sampling defaults to two seconds and can be set to 1–30 seconds. Rates need two samples. A process using one logical core registers as 100% CPU. In regular mode, monitoring pauses in background tabs or when all monitors are hidden. It resumes when a monitor is visible again.

**Low load** keeps terminals and active transfers available across all sessions. It pauses process, disk, and network sampling and checks `/proc/loadavg` at most once every 30 seconds per connection. New sessions wait to load their file lists until you switch the mode off.

Terminal scrollback defaults to 3,000 lines per tab. Under **Settings**, choose 100–10,000 lines for new sessions.

**On a 5 Mbps link**, a two-second sidebar refresh uses an estimated 1.5% of outbound bandwidth for 260 processes, 22 interfaces, and 20 mounts, before protocol overhead. The [bandwidth report](docs/server-load.zh-CN.md) (in Chinese) also includes desktop benchmarks for the older WebView2 client. Low load leaves transfer priority unchanged. Set a download limit separately to leave capacity for other traffic.

## SFTP and file transfers

Enable SFTP on the server to use **Files**. **User / Group** shows numeric UIDs and GIDs. **Modified (UTC)** shows times in UTC. ReefSSH reads entries in batches, limits the directory tree cache, and stops a listing at 50,000 entries or 16 MiB of metadata.

| Action | How it works |
| --- | --- |
| Browse | Dimmed folders in the tree have not yet been read. Click to load one. Only folders with known subfolders have an arrow. Double-click a folder in the list to open it, or enter an absolute path with Alt+D on Windows or Option+D on macOS. |
| Favorites | Click the toolbar star to open favorites. Right-click empty space to bookmark the current directory or a folder to bookmark that folder. Click the pencil to name a favorite or × to remove it. Bookmarks are local to each SSH account, host and port. |
| Go in terminal | Right-click a folder and choose **Go in terminal** to clear pending input and run cd in the terminal. |
| Preview | Right-click a UTF-8 file and choose **Preview**. Scroll past the bottom in **From start** or past the top in **From end** to load ten more lines from the opening snapshot. The viewer strips terminal control codes, colors recognized levels in `.log` files and blocks detected binary files. |
| Live preview | **Live** reads the last 20 lines over SFTP, then runs `tail -F` over SSH. The client normally displays up to one batch every 125 ms. Full batches can arrive every 64 ms to catch up. Streaming skips file polling. If the server cannot run the command or the stream ends, SFTP resumes at the last displayed byte, checking once a second when idle and more often during writes. Each batch contains up to 256 KiB. The viewer retains up to 2,000 lines or 2 MiB. Pausing, closing the preview or switching sessions stops the follower. **Jump to latest** skips the backlog and reloads the last 20 lines. |
| Filter logs | Search retained lines and select a severity level in Live preview, including Docker and PM2 logs. Filtering runs locally. Only matches are exported. |
| Export content | Exports the text currently held in the preview. Up to 10,000 characters go to the clipboard. For longer text, choose a file location. The suggested name includes the line range, counted from the end in reverse mode or from the start of the current live session. |
| Edit visible lines | In a static preview, click **Edit visible lines**, then **Save visible lines**. Only the displayed lines are editable. Logs containing terminal controls are read-only in this mode. |
| View changes | In the built-in editor, visible-line editor or an Nginx block, choose **View changes**. Red marks removals and green marks additions. Compare locally and return to your draft without saving. External editors keep their existing automatic sync behavior. |
| Syntax highlighting | The built-in editor highlights YAML, JSON, JSONC, properties, INI, TOML and .env files. |
| Edit full file | Click **Edit full file** to open a temporary UTF-8 copy (up to 256 MiB) in Notepad or TextEdit. Saving that copy updates the server until you choose **Stop sync** or close the preview. A remote conflict stops sync and keeps your draft. |
| Move | Drag between the tree and list, or within either pane. Verify the destination and click **Move**. A conflict stops the batch without undoing earlier moves. Cross-filesystem moves may be refused. |
| Manage | Right-click to create files or folders, copy paths, refresh, rename or edit permissions. Press F2 or choose **Rename** to edit a selected name immediately. You can also pause, then click the name column once. The name becomes editable after half a second. Double-clicking a selected file or folder opens it. Permission changes apply only to the selected item and preserve special bits. |
| Edit | Double-click a UTF-8 file up to 2 MiB to open it in memory. Click **Save to server**, or press Ctrl+S on Windows or ⌘S on macOS. |
| Resolve conflicts | Keep a copy of your draft if the server reports a conflict or a save is unconfirmed. Reopen the remote path and check any backup before retrying. You can cancel a segment save during preparation. |
| Download | Select files and folders together with Ctrl on Windows or ⌘ on macOS, or use Shift for a range. Click **Download**. Local name conflicts get numbered suffixes. |
| Upload | Browse to the destination and click **Upload** for files, or select **Upload folder** from the dropdown. Existing remote files and folders are never silently replaced or merged. |

**Saving files** does not require Python. If the server cannot safely replace the original, choose **Save a copy** in the built-in editor. External editing stops syncing and keeps the local draft. If a save is unconfirmed, check both the original path and the reported `.reefssh-*.bak` file before retrying. The backup may contain another editor’s changes.

<details>
<summary>How saving works and compatibility limits</summary>

ReefSSH uploads the edited range, builds the new file on the server and checks the file displaced by an atomic exchange. It uses `mv --exchange` or the Linux system call through an existing Perl installation with `syscall.ph`. If exchange is unavailable, **Save a copy** creates a separate private file in the same folder over SFTP. This can transfer the entire file.

You need read and write access to the file and permission to create and rename files in its directory. Allow space for a temporary copy and a backup. ReefSSH checks the owner, group and permission bits. Replacement can affect hard links, ACLs and extended attributes.

Pause active log writers before editing. They may keep writing to the old file after replacement.

</details>

The default download folder is `ReefSSH` under the system Downloads directory. Under **Settings → Download folder**, click **Choose folder** or **Reset**. New transfers use the change immediately. The folder icon next to **Download** opens the local directory. On macOS, choose a file system that supports hard links, such as APFS. Choose a folder outside the app data directory.

Downloads and fresh uploads can keep up to four 32 KiB requests in flight per file. Resumed uploads append in order. If a selected file becomes a folder, the upload stops. Folder transfers skip links and special files, with a limit of 100,000 entries and 128 directory levels per batch. Select the source again if a legacy upload record lacks file identity. Avoid uploading to shared directories where another user can redirect a path between checks.

### Speed limits, pause, and resume

Click the transfer icon or progress text to open **Transfers** at the bottom right of the terminal, above the file list. In low-load mode, use the transfer button in the top bar. Press Esc or click outside to hide the panel while transfers continue.

- In **Settings**, choose **Parallel files** for each new folder download. The default is 4 files at a time, adjustable from 1 to 16.
- In **Settings**, set a default limit in KiB/s for new downloads. For an existing download, click **Speed limit** on its row, enter a value in KiB/s or MiB/s, then click **Apply**. Zero removes the limit. Uploads are unaffected.
- Use **Pause** to keep the current progress and **Resume** to continue. Transient errors get three retries by default. Choose 0–6 in **Settings**. Permission errors, name conflicts, and source changes require manual attention.
- After a disconnect, reconnect with the same host, port, username, and verified host key. Find the **Waiting** task and click **Resume**. Only one tab can take over a task. ReefSSH never signs in automatically when you start it.
- For uploads, ReefSSH writes to a temporary file in the destination folder and renames it after the upload finishes.
- To resume, keep the source and `.reefssh-*.part` files intact. Resuming checks metadata, length, and selected byte ranges. Sampling cannot detect every change. If validation fails, check the files and start a new task.
- Using **Remove** keeps completed and partial files. Clean up temporary files only when you no longer need them. The built-in editor saves outside the transfer queue.

## Commands

When **Files** shows the shell’s current directory, running `cd` in the command bar takes the pane to the new directory. If you browse elsewhere, the command fails, or ReefSSH cannot verify the shell directory, the pane stays put.

Open **Commands** to switch between **History** and **Saved groups**. For a command-bar entry, choose **Insert**, **Run**, or **Save as group**. The remote shell manages commands typed directly in the terminal.

Choose **New group**, name it, and enter one or more commands. Use the folder open in **Files** as the working directory or leave it blank for the current shell directory. Each group runs in a separate `sh` and leaves the interactive shell’s directory unchanged. Failure to enter the requested directory stops the group. Each connection can store up to 100 groups with 8,192 bytes of commands per group.

**Only send commands at an idle shell prompt.** The command bar, history, and saved groups block execution when a full-screen terminal app is detected. Other programs may still be waiting for input.

## SSH and FRP port mapping

In the FRP panel, choose **Add**, then **SSH** or **FRP**. SSH mode reuses the current session without starting frpc or frps. The bottom row listens on local 127.0.0.1 for a server service. The top row requests a listener on the server's 127.0.0.1 for a local service. The server must permit that forwarding direction. Each SSH mapping handles up to 32 simultaneous connections.

Click **Save favorite** on a card to remember its mode, direction and ports for this SSH account. After reconnecting, open **Favorites** to start one mapping or choose **Start all**. ReefSSH asks for confirmation before exposing any public FRP ports from this list. Removing a favorite leaves an active mapping running.

### FRP mode

Connect to a server and choose **+ → FRP → Add** in the lower pane. This optional component is built in. Install TOML-compatible [frp binaries](https://github.com/fatedier/frp/releases) separately. Select trusted local executables in **Tools**. ReefSSH remembers these paths. The first time you open FRP in a session, it checks PATH and common installation directories on that server.

For a custom server installation, enter an absolute path such as `/opt/frp/frpc` or `/opt/frp/frps` in **Tools** and click **Save paths**. ReefSSH checks that the files are executable before replacing the previous settings. Clear either field and save to restore automatic detection for that tool. Manual paths are stored locally per host, SSH port and username. They appear immediately on reconnect, take priority over detection and apply to newly started mappings.

| Add a mapping in | Local tool | Server tool | Local port 336 and server port 99 |
| --- | --- | --- | --- |
| Top row · Local → Server | frpc | frps | Server listens on `0.0.0.0:99` for the local service on `127.0.0.1:336` |
| Bottom row · Server → Local | frps | frpc | Local listener on `127.0.0.1:336` for the server service on `127.0.0.1:99` |

**Top-row listeners can expose a service publicly.** Control access through your firewall and security groups. The component uses TCP and requires SSH exec and TCP forwarding in the chosen direction. It carries the control connection over SSH. Each mapping owns separate temporary configuration and processes. ReefSSH does not modify existing frp services, elevate privileges or change firewall rules.

Copy the loopback or SSH peer address with its port below either number. The button at the top right toggles pause and start. Drag across rows to stop the original mapping, wait for shutdown and start the opposite direction with the same port numbers. An existing service may still occupy the new listening port. Pause a mapping to remove it. Switching tabs keeps the mapping active and suspends its traffic display and FRP latency checks. Removing FRP or disconnecting ends the mappings. They are scoped to the session.

Blue shows upload and green shows download from the local machine. Rates are sampled once per second in kilobits per second, including frp protocol traffic. SSH latency is the session round-trip time. An active mapping indicates successful registration and does not check the availability of the source service.

## External plugins

The terminal, monitors, file browser and commands are built in. The repository’s [plugins](plugins/) directory contains five optional plugins, distributed separately from the installers. Plugins can supply their own labels and messages.

The native client uses **plugin API 2**. Each plugin folder contains a `plugin.json` manifest with `"api": 2`, a `view.json` interface definition, and one remote script (`remote.sh`, `remote.js`, or `remote.py`). When upgrading from v0.3.0, replace plugins that use JavaScript views.

**Portable setup.** Place the five matching plugin folders from this release inside `plugins` next to `ReefSSH.exe` or alongside `ReefSSH.app` on macOS. On startup, ReefSSH checks the complete set against its expected SHA-256 digest. Connect to a server with **Low load** off, click **+** in the lower pane and select **Add** next to a plugin. Only opening its tab starts a server request.

**Custom setup.** A manually selected folder takes precedence. Use this option for other versions, edited files or a subset of plugins. **Disconnect** also disables automatic discovery on subsequent launches.

1. Connect to a server and turn off **Low load**. Click **+** in the lower pane, then **Choose plugin folder**.
2. Select a plugin directory or its parent to load up to 32 plugins. For example, `D:\plugin\docker` loads Docker alone. Selecting `D:\plugin` loads plugins from its immediate subfolders.
3. Check the source, path, plugin names, and SHA-256 digest. Confirm trust and click **Add** for each tab you want, up to 24. Removing a tab leaves the service running.
4. After editing plugin files, select the directory again and confirm trust. Restart ReefSSH when replacing the active directory or using **Disconnect** to detach it.

**Only use reviewed code in a directory writable by trusted users.** The SHA-256 digest detects changes but cannot authenticate the author. Plugins run over SSH with your login account’s permissions. Docker uses `sh` and the Docker CLI. PM2 uses Node.js. Only Nginx, Caddy and firewalld require Python 3. The commands must be available in a non-interactive shell.

| Plugin | Use |
| --- | --- |
| PM2 | Manage projects, check CPU and memory, and follow the output or error log using **Live**. Right-click a row to open the first available log. Requires readable log files, `pm2`, `node` and a running PM2 daemon. |
| Docker | Right-click a container to follow its logs. Select **Terminal** on a running container and choose Bash or sh. By default Docker uses the container’s configured user. **Run as root** selects UID 0. Closing the terminal keeps the host SSH session open. Requires Docker CLI access and the selected shell in the image. |
| Nginx | Browse the main configuration and supported `include` files. Click the pencil on a card to edit that block, including its children. Saving checks the file version and leaves the running service alone. Validate before reloading. Nonstandard installations such as BaoTa and OpenResty can limit validation, site creation and reload. New sites require a directory enabled in the `http` context. |
| Caddy | Switch between `/etc/caddy/Caddyfile` and supported `import` files. Review any proposed addition to the main file. |
| firewalld | Inspect zones, services, and runtime TCP/UDP rules. Start monitoring to see inbound and outbound traffic, available process names, and PIDs per local port. Requires `firewall-cmd` and `ss`. |

**HTTP proxies** · Choose **＋** inside Nginx or Caddy, enter the domain, listening port, and upstream, and review the proposed changes. The plugin validates the configuration and attempts rollback on failure. A separate reload applies all pending disk changes. Set up DNS and TLS separately.

**Port monitoring** · Traffic is host-wide. Zone selection affects rules only. Full TCP/UDP estimates require `ip` and `CAP_NET_RAW`. The fallback estimates ongoing TCP connections from socket counters. A dash means unavailable. Visibility of other users’ processes depends on permissions. Stop monitoring when finished.

## Keyboard shortcuts

| Windows | macOS | Action |
| --- | --- | --- |
| Ctrl+Shift+C / Ctrl+Shift+V | ⌘C / ⌘V | Copy or paste terminal text |
| Ctrl+Shift+F | ⌘F | Search terminal scrollback |
| Ctrl+Shift+O | ⌘O | Toggle the server list |
| Alt+H | Option+H | Search command history |
| Alt+D | Option+D | Edit the remote path |
| Ctrl+S | ⌘S | Save the file in the editor |
| F11 | F11 | Toggle terminal focus mode |

ReefSSH asks before pasting text that includes line breaks or control characters. If the system intercepts a shortcut, use the toolbar instead.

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
- ReefSSH requests process arguments only when the command-line column is visible or **Process Manager** is open. Access depends on server permissions. The limits are about 4 KiB per command line and 3 MiB per sample. Some common secrets are masked, but others can remain visible.
- Jump hosts and authentication chains that require a public key followed by keyboard-interactive prompts are not supported.

## Build from source

Use stable Rust with Cargo. Run the following commands from the project root. The native client in `src/native/` uses Iced’s tiny-skia renderer and requires no frontend development server.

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

Run `cargo test --release --locked` for the main suite and `cargo test --release --locked -p russh-sftp --lib` for the SFTP client. The [test guide in Chinese](tests/README.md) covers SSH/SFTP loopback, stalled transfers, opaque binary handles, terminal input under load, plugin authorization, manual desktop checks, and the monitor benchmark.

Start the [packaging workflow](.github/workflows/package.yml) manually from **Actions → Package ReefSSH → Run workflow**. Branch and tag pushes skip packaging. It tests on Windows x64 and Apple silicon by default. Select `intel` to test on an Intel Mac. Both Mac runners build and verify the same universal package.

**For maintainers** · Publishing requires a manual run on `main` with `publish` enabled. The Linux save tests and both desktop builds must pass, and both installers must match their SHA-256 digests. The workflow creates a `vX.Y.Z` tag from `Cargo.toml` or verifies that the existing tag points to the tested commit. Keep `main` on that commit until publication finishes.

## License

ReefSSH is licensed under the [MIT License](LICENSE). See the [third-party notices](THIRD-PARTY-NOTICES.txt) for bundled dependencies.
