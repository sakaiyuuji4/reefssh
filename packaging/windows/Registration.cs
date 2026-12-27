using System;
using System.ComponentModel;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Cryptography;
using Microsoft.Win32;
using Microsoft.Win32.SafeHandles;

namespace ReefSetup
{
    internal static class Registration
    {
        private const string KeyName = @"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\ReefSSH";
        private const string LinkHash = "ReefSSHShortcutSHA256";
        private const string LinkIndex = "ReefSSHShortcutIndex";
        private const int MaxIndex = 100;
        private const RegistryValueOptions Raw = RegistryValueOptions.DoNotExpandEnvironmentNames;

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern SafeFileHandle CreateFile(string name, uint access, FileShare share,
            IntPtr security, FileMode mode, uint flags, IntPtr template);

        private static RegistryKey Hive(bool all)
        {
            return RegistryKey.OpenBaseKey(all ? RegistryHive.LocalMachine : RegistryHive.CurrentUser,
                RegistryView.Registry64);
        }

        private static string ReadLocation(RegistryKey key)
        {
            if (key == null) return null;
            string value = key.GetValue("InstallLocation", null, Raw) as string;
            return String.IsNullOrWhiteSpace(value) ? null : value;
        }

        internal static string Location(bool all)
        {
            using (RegistryKey hive = Hive(all))
            using (RegistryKey key = hive.OpenSubKey(KeyName))
                return ReadLocation(key);
        }

        private static bool Matches(RegistryKey key, string directory)
        {
            string location = ReadLocation(key);
            return location != null && String.Equals(location.TrimEnd('\\'), directory,
                StringComparison.OrdinalIgnoreCase);
        }

#if !UNINSTALLER
        private static Version CheckInstallation(RegistryKey key, string directory)
        {
            Version version;
            string command = "\"" + Path.Combine(directory, "Uninstall.exe") + "\"";
            if (key == null || !Matches(key, directory) ||
                !String.Equals(key.GetValue("DisplayName", null, Raw) as string, "ReefSSH", StringComparison.Ordinal) ||
                !String.Equals(key.GetValue("UninstallString", null, Raw) as string, command, StringComparison.OrdinalIgnoreCase) ||
                !Version.TryParse(key.GetValue("DisplayVersion", null, Raw) as string, out version) ||
                version.Build < 0 || version.Revision >= 0)
                throw new IOException("原安装记录不完整或位置已变化，已停止升级。");
            return version;
        }

        internal static Version InstalledVersion(string directory, bool all)
        {
            using (RegistryKey hive = Hive(all))
            using (RegistryKey key = hive.OpenSubKey(KeyName))
                return CheckInstallation(key, directory);
        }

        // Keep the existing shortcut, uninstall command and user customizations.
        // This single registry value is the last step of the upgrade.
        internal static void UpdateVersion(string directory, bool all, Version previous)
        {
            using (RegistryKey hive = Hive(all))
            using (RegistryKey key = hive.OpenSubKey(KeyName, true))
            {
                if (!previous.Equals(CheckInstallation(key, directory)))
                    throw new IOException("已安装的版本发生变化，请重新打开向导。");
                key.SetValue("DisplayVersion", Assembly.GetExecutingAssembly().GetName().Version.ToString(3));
            }
        }
#endif

        private static string Programs(bool all)
        {
            string folder = Environment.GetFolderPath(all ? Environment.SpecialFolder.CommonPrograms
                : Environment.SpecialFolder.Programs);
            if (String.IsNullOrEmpty(folder) || !Path.IsPathRooted(folder) ||
                (File.GetAttributes(folder) & FileAttributes.ReparsePoint) != 0)
                throw new IOException("无法确定开始菜单的程序目录。");
            return folder;
        }

        private static string Shortcut(string folder, int index)
        {
            return Path.Combine(folder, index == 0 ? "ReefSSH.lnk" : "ReefSSH (" + index + ").lnk");
        }

        private static int Index(RegistryKey key)
        {
            object value = key.GetValue(LinkIndex, 0, Raw);
            return value is int && (int)value >= 0 && (int)value <= MaxIndex ? (int)value : -1;
        }

        private static string OwnedShortcut(RegistryKey key, bool all)
        {
            string digest = key.GetValue(LinkHash, null, Raw) as string;
            int index = Index(key);
            if (String.IsNullOrEmpty(digest) || index < 0) return null;
            string link = Shortcut(Programs(all), index);
            return Hash(link) == digest ? link : null;
        }

        private static int FreeIndex(string folder)
        {
            for (int i = 0; i <= MaxIndex; i++)
            {
                try { File.GetAttributes(Shortcut(folder, i)); }
                catch (FileNotFoundException) { return i; }
            }
            throw new IOException("开始菜单中同名快捷方式过多，请先核对。");
        }

        // Do not load a pre-existing .lnk through the shell. Only remove the exact shortcut
        // produced by this installation, even when a user has subsequently reused its name.
        private static string Hash(string file)
        {
            FileAttributes attributes;
            try { attributes = File.GetAttributes(file); }
            catch (FileNotFoundException) { return null; }
            if ((attributes & (FileAttributes.Directory | FileAttributes.ReparsePoint)) != 0)
                return String.Empty;
            using (FileStream stream = File.OpenRead(file))
            using (var sha = SHA256.Create())
                return stream.Length > 1024 * 1024 ? String.Empty :
                    Convert.ToBase64String(sha.ComputeHash(stream));
        }

        private static string CreateShortcut(string link, string executable)
        {
            string temp = Path.Combine(Path.GetDirectoryName(link), Guid.NewGuid().ToString("N") + ".lnk");
            try
            {
                object shell = Activator.CreateInstance(Type.GetTypeFromProgID("WScript.Shell", true));
                try
                {
                    object item = ((dynamic)shell).CreateShortcut(temp);
                    try
                    {
                        dynamic shortcut = item;
                        shortcut.TargetPath = executable;
                        shortcut.WorkingDirectory = Path.GetDirectoryName(executable);
                        shortcut.Description = "ReefSSH";
                        shortcut.Save();
                    }
                    finally { Marshal.FinalReleaseComObject(item); }
                }
                finally { Marshal.FinalReleaseComObject(shell); }
                string digest = Hash(temp);
                if (String.IsNullOrEmpty(digest)) throw new IOException("无法创建开始菜单快捷方式。");
                File.Move(temp, link); // Never overwrite an unrelated or concurrently created link.
                return digest;
            }
            catch
            {
                File.Delete(temp);
                throw;
            }
        }

        internal static void Add(string directory, bool all)
        {
            directory = Path.GetFullPath(directory).TrimEnd('\\');
            string executable = Path.Combine(directory, "ReefSSH.exe");
            string uninstall = Path.Combine(directory, "Uninstall.exe");
            if (!File.Exists(executable) || !File.Exists(uninstall))
                throw new IOException("缺少主程序或卸载程序，无法登记安装信息。");
            string folder = Programs(all);
            string version = Assembly.GetExecutingAssembly().GetName().Version.ToString(3);
            using (RegistryKey hive = Hive(all))
            {
                bool fresh;
                string link;
                string digest;
                int index;
                using (RegistryKey previous = hive.OpenSubKey(KeyName))
                {
                    fresh = previous == null;
                    if (!fresh && !Matches(previous, directory))
                        throw new IOException("此安装范围已登记其他目录，请先卸载原来的 ReefSSH。");
                    link = fresh ? null : OwnedShortcut(previous, all);
                    digest = link == null ? null : previous.GetValue(LinkHash, null, Raw) as string;
                    index = link == null ? FreeIndex(folder) : Index(previous);
                    if (link == null) link = Shortcut(folder, index);
                }
                string created = null;
                bool newKey = false;
                try
                {
                    if (digest == null) digest = created = CreateShortcut(link, executable);
                    using (RegistryKey key = hive.CreateSubKey(KeyName))
                    {
                        if (key == null) throw new IOException("无法创建 Windows 卸载信息。");
                        if (fresh && (key.ValueCount != 0 || key.SubKeyCount != 0))
                            throw new IOException("卸载信息已被其他程序修改，请重试。");
                        newKey = fresh;
                        // On a repair the uninstaller remains valid even if updating the
                        // cosmetic fields fails. Publish the visible name last on first install.
                        key.SetValue("InstallLocation", directory);
                        key.SetValue("UninstallString", "\"" + uninstall + "\"");
                        key.SetValue(LinkHash, digest);
                        key.SetValue(LinkIndex, index, RegistryValueKind.DWord);
                        key.SetValue("DisplayIcon", "\"" + executable + "\",0");
                        key.SetValue("DisplayVersion", version);
                        key.SetValue("NoModify", 1, RegistryValueKind.DWord);
                        key.SetValue("NoRepair", 1, RegistryValueKind.DWord);
                        key.SetValue("DisplayName", "ReefSSH");
                    }
                }
                catch
                {
                    try
                    {
                        if (newKey)
                        {
                            bool owned;
                            using (RegistryKey key = hive.OpenSubKey(KeyName))
                                owned = key != null && (key.ValueCount == 0 || Matches(key, directory));
                            if (owned) hive.DeleteSubKey(KeyName, false);
                        }
                    }
                    finally
                    {
                        if (created != null && Hash(link) == created) File.Delete(link);
                    }
                    throw;
                }
            }
        }

        internal static void Preflight(string directory, bool all)
        {
            directory = Path.GetFullPath(directory).TrimEnd('\\');
            using (RegistryKey hive = Hive(all))
            using (RegistryKey key = hive.OpenSubKey(KeyName, RegistryKeyPermissionCheck.Default,
                RegistryRights.ReadKey | RegistryRights.Delete))
            {
                if (!Matches(key, directory) || key.SubKeyCount != 0)
                    throw new IOException("卸载记录与目录不符或存在其他子项，已停止卸载。");
                string link = OwnedShortcut(key, all);
                if (link == null) return;
                if ((File.GetAttributes(link) & FileAttributes.ReadOnly) != 0)
                    throw new IOException("开始菜单快捷方式为只读，请取消只读后再试。");
                const uint DeleteAccess = 0x10000, OpenReparsePoint = 0x00200000;
                using (SafeFileHandle file = CreateFile(link, DeleteAccess, FileShare.ReadWrite | FileShare.Delete,
                    IntPtr.Zero, FileMode.Open, OpenReparsePoint, IntPtr.Zero))
                    if (file.IsInvalid) throw new Win32Exception(Marshal.GetLastWin32Error());
            }
        }

        internal static void Remove(string directory, bool all)
        {
            directory = Path.GetFullPath(directory).TrimEnd('\\');
            using (RegistryKey hive = Hive(all))
            {
                using (RegistryKey key = hive.OpenSubKey(KeyName))
                {
                    if (!Matches(key, directory)) return;
                    string link = OwnedShortcut(key, all);
                    if (link != null) File.Delete(link);
                }
                hive.DeleteSubKey(KeyName, false);
            }
        }
    }
}
