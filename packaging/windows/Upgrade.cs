#if !UNINSTALLER
using System;
using System.Diagnostics;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace ReefSetup
{
    internal static partial class Engine
    {
        internal static bool SelectAllUsers(string current, string machine, bool? requested)
        {
            if (requested.HasValue && (requested.Value ? machine : current) == null)
                throw new IOException("未找到对应范围的安装记录，请重新打开安装程序。");
            return requested ?? (current == null && machine != null);
        }

        internal static void RequireEmpty(string path)
        {
            if (Directory.Exists(path) && Directory.GetFileSystemEntries(path).Length != 0)
                throw new IOException("目标目录非空且没有匹配的安装记录，请选择空目录。\n" + path);
        }

        internal static string UpgradeStage(string path)
        {
            // Leave room for "old\THIRD-PARTY-NOTICES.txt" at the longest
            // installation path supported by the .NET Framework installer.
            return Path.Combine(Path.GetDirectoryName(path), ".rs-" + Guid.NewGuid().ToString("N"));
        }

        private static void Upgrade(string path, bool all)
        {
            // Re-open the registration under the install mutex, including after UAC.
            Version previous = Registration.InstalledVersion(path, all);
            if (all) MachineParent(Path.Combine(path, App), false); // Include the installation directory itself.
            string stage = UpgradeStage(path);
            CreateDirectory(stage, all);
            try
            {
                using (UserData.Pin(path))
                using (UserData.Pin(stage))
                {
                    Validate(path, all);
                    Extract(stage, all);
                    ReplacePayload(path, stage, all, previous, delegate {
                        Registration.UpdateVersion(path, all, previous);
                    });
                }
            }
            finally { DiscardStagedFiles(stage); }
        }

        // Reparse points and hard links must not be treated as owned payloads.
        [StructLayout(LayoutKind.Sequential)]
        private struct FileInformation
        {
            public uint Attributes, CreatedLow, CreatedHigh, AccessedLow, AccessedHigh;
            public uint WrittenLow, WrittenHigh, Volume, SizeHigh, SizeLow, Links, IndexHigh, IndexLow;
        }

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool GetFileInformationByHandle(SafeFileHandle file, out FileInformation info);

        private static void CheckPayload(string path, string name, bool all, Version previous)
        {
            RejectLinks(path);
            if ((File.GetAttributes(path) & (FileAttributes.Directory | FileAttributes.ReadOnly)) != 0)
                throw new IOException("安装文件类型或权限异常，已停止升级。\n" + path);

            // Opening the image for writing also rejects a running client in another account.
            FileStream file;
            try { file = File.Open(path, FileMode.Open, FileAccess.ReadWrite, FileShare.None); }
            catch (Exception e)
            {
                throw new IOException("请先退出 ReefSSH 和卸载程序，再检查文件是否可写。\n" + path, e);
            }
            using (file)
            {
                FileInformation info;
                if (!GetFileInformationByHandle(file.SafeFileHandle, out info) || info.Links != 1 ||
                    (info.Attributes & (uint)FileAttributes.ReparsePoint) != 0)
                    throw new IOException("安装文件为链接或无法确认文件身份。\n" + path);
                if (name == Marker)
                {
                    var expected = Encoding.ASCII.GetBytes(all ? "all" : "current");
                    if (file.Length != expected.Length || !StartsWith(file, expected))
                        throw new IOException("安装范围与原有标记不匹配，已停止升级。");
                }
                else if (name == App)
                {
                    if (!IsClient(file)) throw new IOException("无法识别原有的 ReefSSH.exe，已停止升级。");
                }
                else if (name != Tool)
                {
                    if (!StartsWith(file, Encoding.ASCII.GetBytes(name == "LICENSE" ? "MIT License" : "ReefSSH")))
                        throw new IOException("无法确认原有文件的归属，已停止升级。\n" + path);
                }
            }
            if (name == Tool)
            {
                FileVersionInfo version = FileVersionInfo.GetVersionInfo(path);
                if (version.ProductName != "ReefSSH" || !Equal(version.OriginalFilename, Tool) ||
                    version.CompanyName != "ReefSSH contributors" ||
                    !previous.Equals(new Version(version.FileMajorPart, version.FileMinorPart, version.FileBuildPart)))
                    throw new IOException("卸载程序与原有安装记录不匹配，已停止升级。");
            }
        }

        private static bool StartsWith(Stream file, byte[] bytes)
        {
            foreach (byte b in bytes) if (file.ReadByte() != b) return false;
            return true;
        }

        // Older Rust executables have no version resource. Check the x64 PE header
        // and the application's embedded storage names without loading any code.
        private static bool IsClient(FileStream file)
        {
            if (file.Length < 64 || file.Length > 256 * 1024 * 1024) return false;
            var reader = new BinaryReader(file, Encoding.ASCII, true);
            if (reader.ReadUInt16() != 0x5a4d) return false;
            file.Position = 60;
            int offset = reader.ReadInt32();
            const int headerBytes = 24, optionalBytes = 240;
            if (offset < 64 || offset > file.Length - headerBytes - optionalBytes) return false;
            file.Position = offset;
            if (reader.ReadUInt32() != 0x4550 || reader.ReadUInt16() != 0x8664) return false;
            file.Position = offset + 20;
            if (reader.ReadUInt16() < optionalBytes || (reader.ReadUInt16() & 0x2002) != 2 ||
                reader.ReadUInt16() != 0x20b) return false; // Executable PE32+, not a DLL.
            // A managed Setup also contains the entire client as an embedded resource.
            // Reject it by checking the COM descriptor in the PE32+ data directories.
            file.Position = offset + headerBytes + 112 + 14 * 8;
            if (reader.ReadUInt32() != 0) return false;

            var buffer = new byte[32768];
            bool marker = false, portable = false, settings = false;
            int carry = 0, count;
            while ((count = file.Read(buffer, carry, buffer.Length - carry)) > 0)
            {
                string block = Encoding.ASCII.GetString(buffer, 0, carry + count);
                marker |= block.Contains(Marker);
                portable |= block.Contains("HarborData");
                settings |= block.Contains("connections.json");
                if (marker && portable && settings) return true;
                int length = count + carry;
                carry = Math.Min(16, length);
                Buffer.BlockCopy(buffer, length - carry, buffer, 0, carry);
            }
            return false;
        }

        // Keep the original marker and every non-payload file in place. All
        // moves are on one volume and never overwrite a newly arrived file.
        internal static void ReplacePayload(string path, string stage, bool all, Version previous, Action commit)
        {
            if (previous > Assembly.GetExecutingAssembly().GetName().Version)
                throw new IOException("已安装的版本较新，无法降级。");
            RejectLinks(path);
            RejectLinks(stage);
            CheckPayload(Path.Combine(path, Marker), Marker, all, previous);
            foreach (string name in Payload) CheckPayload(Path.Combine(path, name), name, all, previous);
            string backup = Path.Combine(stage, "old");
            Directory.CreateDirectory(backup);
            int saved = 0, published = 0;
            try
            {
                // Take the old client out of service first and publish the new one last.
                foreach (string name in Payload)
                {
                    File.Move(Path.Combine(path, name), Path.Combine(backup, name));
                    saved++;
                }
                for (int i = Payload.Length - 1; i >= 0; i--)
                {
                    string name = Payload[i];
                    File.Move(Path.Combine(stage, name), Path.Combine(path, name));
                    published++;
                }
                commit();
            }
            catch (Exception failure)
            {
                try
                {
                    for (int i = Payload.Length - published; i < Payload.Length; i++)
                    {
                        string name = Payload[i];
                        File.Move(Path.Combine(path, name), Path.Combine(stage, name));
                    }
                    for (int i = saved - 1; i >= 0; i--)
                    {
                        string name = Payload[i];
                        File.Move(Path.Combine(backup, name), Path.Combine(path, name));
                    }
                    Directory.Delete(backup, false);
                }
                catch (Exception rollback)
                {
                    throw new IOException("升级中断，未能完全恢复。请保留并检查原文件备份。\n" + backup,
                        new AggregateException(failure, rollback));
                }
                throw;
            }
            DiscardStagedFiles(backup);
        }

        private static void DiscardStagedFiles(string directory)
        {
            // A locked backup must not turn a committed upgrade into a failed
            // installation. Never recurse into a retained recovery directory.
            try { RemoveFiles(directory); }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }
    }
}
#endif
