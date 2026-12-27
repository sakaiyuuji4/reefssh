using System;
using System.Diagnostics;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Threading;
using System.Windows.Forms;

[assembly: AssemblyTitle("ReefSSH")]
[assembly: AssemblyProduct("ReefSSH")]
[assembly: AssemblyCompany("ReefSSH contributors")]

namespace ReefSetup
{
    internal static partial class Engine
    {
        private const string Marker = "ReefSSH.install";
        private const string App = "ReefSSH.exe";
        private const string Tool = "Uninstall.exe";
        private static readonly string[] Payload = { App, "LICENSE", "THIRD-PARTY-NOTICES.txt", Tool };
        internal static string InstalledPath { get; private set; }
        internal static bool InstalledForAll { get; private set; }

        private static bool Admin {
            get { return new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator); }
        }
        private static bool Equal(string a, string b) {
            return String.Equals(a, b, StringComparison.OrdinalIgnoreCase);
        }
        private static string Special(Environment.SpecialFolder id) {
            string dir = Environment.GetFolderPath(id);
            if (String.IsNullOrEmpty(dir)) throw new IOException("无法读取系统目录。");
            return dir;
        }
        internal static string DefaultPath(bool all) {
            return Path.Combine(all ? Special(Environment.SpecialFolder.ProgramFiles) :
                Path.Combine(Special(Environment.SpecialFolder.LocalApplicationData), "Programs"), "ReefSSH");
        }
        private static bool Below(string child, string root) {
            return child.StartsWith(root.TrimEnd('\\') + "\\", StringComparison.OrdinalIgnoreCase);
        }
        private static void RejectLinks(string path) {
            try {
                if ((File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0)
                    throw new IOException("安装路径不能经过链接或目录联接。");
            } catch (FileNotFoundException) { } catch (DirectoryNotFoundException) { }
        }
        internal static string Validate(string path, bool all) {
            if (String.IsNullOrWhiteSpace(path) || path.Length > 200 ||
                path.Length < 4 || path[1] != ':' || path[2] != '\\' ||
                path.IndexOfAny(new [] { '/', '*', '?', '"', '<', '>', '|' }) >= 0 ||
                path.IndexOf(':', 2) >= 0) throw new IOException("请选择本地磁盘上的完整路径。");
            string full = Path.GetFullPath(path).TrimEnd('\\');
            if (!Equal(path.TrimEnd('\\'), full) || !Equal(Path.GetFileName(full), "ReefSSH"))
                throw new IOException("安装目录应以 \\ReefSSH 结尾，不能包含相对路径。");
            string drive = Path.GetPathRoot(full);
            if (new DriveInfo(drive).DriveType != DriveType.Fixed)
                throw new IOException("请选择本地固定磁盘。");
            foreach (string part in full.Substring(3).Split('\\')) {
                if (part.EndsWith(".") || part.Trim() != part || part.Contains("~"))
                    throw new IOException("请使用完整的目录名，不要使用短文件名或末尾句点。");
            }
            if (all) {
                if (!Below(full, drive + "Program Files") && !Below(full, drive + "Program Files (x86)"))
                    throw new IOException("所有用户安装请选择磁盘下的 Program Files 或 Program Files (x86) 目录。");
            } else if (!Below(full, Special(Environment.SpecialFolder.UserProfile))) {
                throw new IOException("当前用户安装请选择个人文件夹内的目录。");
            }
            string data = UserData.Path;
            if (Equal(full, data) || Below(full, data) || Below(data, full) ||
                Below(full, Special(Environment.SpecialFolder.Windows)))
                throw new IOException("不能在应用数据或系统目录中安装。");
            for (DirectoryInfo d = new DirectoryInfo(full); d != null; d = d.Parent)
                RejectLinks(d.FullName);
            return full;
        }

        // Only these named resources can enter the installation directory.
#if !UNINSTALLER
        internal static void Extract(string directory, bool all) {
            if (Directory.GetFileSystemEntries(directory).Length != 0)
                throw new IOException("请选择空的 ReefSSH 文件夹。");
            foreach (string name in Payload) {
                using (Stream file = Assembly.GetExecutingAssembly().GetManifestResourceStream(name)) {
                    if (file == null) throw new IOException("缺少文件 " + name);
                    using (Stream output = new FileStream(Path.Combine(directory, name), FileMode.CreateNew, FileAccess.Write))
                        file.CopyTo(output);
                }
            }
            using (var marker = new StreamWriter(new FileStream(Path.Combine(directory, Marker), FileMode.CreateNew)))
                marker.Write(all ? "all" : "current");
        }
#endif
        private static void CreateDirectory(string path, bool all) {
            if (!all) { Directory.CreateDirectory(path); return; }
            var acl = new DirectorySecurity();
            acl.SetAccessRuleProtection(true, false);
            foreach (var id in new [] { WellKnownSidType.BuiltinAdministratorsSid, WellKnownSidType.LocalSystemSid, WellKnownSidType.BuiltinUsersSid }) {
                acl.AddAccessRule(new FileSystemAccessRule(new SecurityIdentifier(id, null),
                    id == WellKnownSidType.BuiltinUsersSid ? FileSystemRights.ReadAndExecute : FileSystemRights.FullControl,
                    InheritanceFlags.ContainerInherit | InheritanceFlags.ObjectInherit,
                    PropagationFlags.None, AccessControlType.Allow));
            }
            Directory.CreateDirectory(path, acl);
        }
        // Never trust a writable folder simply because its name is "Program Files".
        private static void MachineParent(string path, bool create) {
            var chain = new System.Collections.Generic.Stack<DirectoryInfo>();
            for (var d = new DirectoryInfo(path).Parent; d != null && d.Parent != null; d = d.Parent)
                chain.Push(d);
            while (chain.Count != 0) {
                var folder = chain.Pop();
                if (create && !folder.Exists) CreateDirectory(folder.FullName, true);
                RejectLinks(folder.FullName);
                DirectorySecurity security = Directory.GetAccessControl(folder.FullName);
                var owner = security.GetOwner(typeof(SecurityIdentifier));
                if (!Trusted(owner)) throw new IOException("请选择由管理员管理的 Program Files 目录。");
                foreach (FileSystemAccessRule rule in security.GetAccessRules(true, true, typeof(SecurityIdentifier))) {
                    if (rule.AccessControlType == AccessControlType.Allow &&
                        (rule.PropagationFlags & PropagationFlags.InheritOnly) == 0 &&
                        (rule.FileSystemRights & (FileSystemRights.Modify & ~FileSystemRights.ReadAndExecute |
                            FileSystemRights.DeleteSubdirectoriesAndFiles | FileSystemRights.ChangePermissions |
                            FileSystemRights.TakeOwnership)) != 0 && !Trusted(rule.IdentityReference))
                        throw new IOException("安装父目录允许普通用户修改，请改用受保护的 Program Files 目录。");
                }
            }
        }
        private static bool Trusted(IdentityReference id) {
            return id.Value == "S-1-5-18" || id.Value == "S-1-5-32-544" ||
                id.Value == "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464" ||
                (Admin && id.Equals(WindowsIdentity.GetCurrent().User));
        }
#if !UNINSTALLER
        internal static void Install(string path, bool all, bool upgrade) {
            path = Validate(path, all);
            if (all && !Admin) {
                if (upgrade) Registration.InstalledVersion(path, true);
                Elevate(upgrade ? "--upgrade-machine" : "--install-machine", path);
                return;
            }
            using (var mutex = Acquire(all)) {
                if (upgrade) {
                    Upgrade(path, all);
                    return;
                }
                if (Registration.Location(all) != null)
                    throw new IOException("安装记录已变化，请重新打开向导确认升级位置。");
                RequireEmpty(path);
                string parent = Path.GetDirectoryName(path);
                if (all) MachineParent(path, true);
                string stage = Path.Combine(parent, ".ReefSSH-" + Guid.NewGuid().ToString("N"));
                CreateDirectory(stage, all);
                try {
                    Validate(path, all);
                    RejectLinks(stage);
                    Extract(stage, all);
                    if (Directory.Exists(path)) Directory.Delete(path, false);
                    Directory.Move(stage, path);
                    try { Registration.Add(path, all); }
                    catch { RemoveFiles(path); throw; }
                } finally {
                    if (Directory.Exists(stage)) RemoveFiles(stage);
                }
            }
        }
        internal static void Launch(string path) {
            if (Admin) throw new IOException("请从开始菜单以普通用户身份启动。");
            Process.Start(new ProcessStartInfo(Path.Combine(path, App)) { WorkingDirectory = path, UseShellExecute = false });
        }
#endif
        private static Mutex Acquire(bool all) {
            bool owner;
            var mutex = new Mutex(true, all ? @"Global\ReefSSH.InstallMachine" : @"Local\ReefSSH.InstallUser", out owner);
            if (!owner) { mutex.Dispose(); throw new IOException("另一个安装或卸载操作正在进行。"); }
            return mutex;
        }
        private static void Elevate(string action, string path) {
            string executable = action == "--remove-machine" ? Path.Combine(path, Tool) : Application.ExecutablePath;
            using (var worker = Process.Start(new ProcessStartInfo(executable,
                action + " \"" + path + "\"") { UseShellExecute = true, Verb = "runas",
                WorkingDirectory = Environment.SystemDirectory })) {
                worker.WaitForExit();
                if (worker.ExitCode != 0) throw new IOException("管理员操作未完成。");
            }
        }
        internal static void RemoveFiles(string directory) {
            RejectLinks(directory);
            foreach (string file in Payload) {
                string name = Path.Combine(directory, file);
                RejectLinks(name);
                File.Delete(name);
            }
            File.Delete(Path.Combine(directory, Marker));
            if (Directory.GetFileSystemEntries(directory).Length == 0) Directory.Delete(directory, false);
        }
#if UNINSTALLER || SELFTEST
        internal static string RetainedFilesNotice(string directory) {
            return Directory.Exists(directory)
                ? "已保留安装目录中的其他文件。\n" + directory +
                  "\n\n如需原址重装，请先将 plugins 等文件移出该目录，安装后再移回。"
                : null;
        }
#endif
#if UNINSTALLER
        internal static string DataNotice { get; private set; }
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool MoveFileEx(string current, string next, int flags);
        private static void Identify(string root) {
            bool all = Equal(root, Registration.Location(true));
            if (!all && !Equal(root, Registration.Location(false))) throw new IOException("未找到 ReefSSH 安装记录。");
            root = Validate(root, all);
            if (all && Admin) MachineParent(root, false);
            string file = Path.Combine(root, Marker);
            RejectLinks(file);
            if (new FileInfo(file).Length > 12) throw new IOException("安装记录损坏。");
            string scope = File.ReadAllText(file);
            if (scope != (all ? "all" : "current"))
                throw new IOException("未找到与此路径匹配的 ReefSSH 安装记录。");
            InstalledForAll = all;
            InstalledPath = root;
        }
        internal static void Uninstall(bool deleteData) {
            using (UserData.Lock()) {
                if (InstalledForAll && !Admin) Elevate("--remove-machine", InstalledPath);
                else Remove(InstalledForAll);
            }
            DataNotice = RetainedFilesNotice(InstalledPath);
            if (deleteData) {
                try { UserData.Delete(); }
                catch (Exception error) {
                    DataNotice = "应用已卸载，部分数据已保留。" + error.Message +
                        (DataNotice == null ? "" : "\n\n" + DataNotice);
                }
            }
        }
        private static void Remove(bool all) {
            using (var mutex = Acquire(all)) {
                Identify(InstalledPath);
                if (InstalledForAll != all) throw new IOException("安装范围已变更，已终止卸载。");
                Registration.Preflight(InstalledPath, all);
                var names = new System.Collections.Generic.List<string>(Payload) { Marker };
                foreach (string file in names) {
                    string path = Path.Combine(InstalledPath, file);
                    RejectLinks(path);
                    if (!File.Exists(path)) continue;
                    if ((File.GetAttributes(path) & FileAttributes.ReadOnly) != 0)
                        throw new IOException("请取消文件只读属性后重试。" + path);
                    if (file != Tool) using (File.Open(path, FileMode.Open, FileAccess.Read, FileShare.None)) { }
                }
                string stage = Path.Combine(Path.GetDirectoryName(InstalledPath), ".ReefSSH-" + Guid.NewGuid().ToString("N"));
                CreateDirectory(stage, all);
                try {
                    foreach (string file in names) {
                        string path = Path.Combine(InstalledPath, file);
                        if (File.Exists(path)) File.Move(path, Path.Combine(stage, file));
                    }
                    Registration.Remove(InstalledPath, all);
                } catch {
                    foreach (string file in names) {
                        string backup = Path.Combine(stage, file);
                        if (File.Exists(backup)) File.Move(backup, Path.Combine(InstalledPath, file));
                    }
                    Directory.Delete(stage, false);
                    throw;
                }
                foreach (string file in names) {
                    string backup = Path.Combine(stage, file);
                    try { File.Delete(backup); }
                    catch (UnauthorizedAccessException) { if (!all || !MoveFileEx(backup, null, 4)) throw; }
                    catch (IOException) { if (!all || !MoveFileEx(backup, null, 4)) throw; }
                }
                if (Directory.GetFileSystemEntries(stage).Length == 0) Directory.Delete(stage, false);
                else if (all) MoveFileEx(stage, null, 4);
                if (Directory.GetFileSystemEntries(InstalledPath).Length == 0) Directory.Delete(InstalledPath, false);
            }
        }
#endif

        [STAThread]
        public static int Main(string[] args) {
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            try {
#if UNINSTALLER
                if (args.Length == 0) {
                    Identify(Path.GetDirectoryName(Application.ExecutablePath));
                    if (InstalledForAll) {
                        Directory.SetCurrentDirectory(Environment.SystemDirectory);
                        Application.Run(new Wizard());
                        return 0;
                    }
                    // Run the UI outside the install directory so that the original tool can be removed.
                    string temp = Path.Combine(Path.GetTempPath(), "ReefSSH-remove-" + Guid.NewGuid().ToString("N") + ".exe");
                    File.Copy(Application.ExecutablePath, temp, false);
                    Process.Start(new ProcessStartInfo(temp, "--remove-ui \"" + InstalledPath + "\"") {
                        WorkingDirectory = Environment.SystemDirectory, UseShellExecute = false });
                    return 0;
                }
                if (args.Length != 2) throw new IOException("请使用安装目录中的卸载程序。");
                if (args[0] == "--remove-machine" && !Equal(args[1], Registration.Location(true)))
                    throw new IOException("没有匹配的全局安装。");
                Identify(args[1]);
                if (args[0] == "--remove-machine" && Admin && InstalledForAll) {
                    Remove(true);
                    return 0;
                }
                if (args[0] != "--remove-ui") throw new IOException("管理员授权失败。");
#else
                if (args.Length == 2 && Admin && (args[0] == "--install-machine" || args[0] == "--upgrade-machine")) {
                    Install(args[1], true, args[0] == "--upgrade-machine");
                    return 0;
                }
                if (args.Length == 2 && args[0] == "--upgrade" && (args[1] == "current" || args[1] == "all")) {
                    Application.Run(new Wizard(args[1] == "all"));
                    return 0;
                }
                if (args.Length != 0) throw new IOException("请从安装向导中选择安装位置。");
#endif
                Application.Run(new Wizard());
                return 0;
            } catch (Exception error) {
                MessageBox.Show(error.Message, "ReefSSH", MessageBoxButtons.OK, MessageBoxIcon.Error);
                return 1;
            }
        }
    }
}
