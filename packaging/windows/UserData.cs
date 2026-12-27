using System;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Runtime.Serialization;
using System.Runtime.Serialization.Json;
using System.Text;
using System.Text.RegularExpressions;
using Microsoft.Win32.SafeHandles;
using IOPath = System.IO.Path;

namespace ReefSetup
{
    internal static class UserData
    {
        internal static readonly string Path = DataPath();

        private static string DataPath()
        {
            string parent = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            if (String.IsNullOrEmpty(parent) || !IOPath.IsPathRooted(parent))
                throw new IOException("无法确定当前用户的本地数据目录。");
            return IOPath.Combine(parent, "ReefSSH");
        }

        internal static IDisposable Lock() { return LockAt(Path); }
        internal static void Delete() { DeleteAt(Path); }

        // Keep the directory itself from being renamed while walking its children.
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern SafeFileHandle CreateFile(string name, uint access, FileShare share,
            IntPtr security, FileMode mode, uint flags, IntPtr template);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern uint GetFinalPathNameByHandle(SafeFileHandle file, StringBuilder buffer,
            uint capacity, uint flags);

        private static FileAttributes? Attributes(string path)
        {
            try { return File.GetAttributes(path); }
            catch (FileNotFoundException) { return null; }
            catch (DirectoryNotFoundException) { return null; }
        }

        private static bool Exists(string path, bool directory)
        {
            FileAttributes? value = Attributes(path);
            if (!value.HasValue) return false;
            if ((value.Value & FileAttributes.ReparsePoint) != 0 ||
                ((value.Value & FileAttributes.Directory) != 0) != directory)
                throw new IOException("发现链接或异常文件，已停止清理。请手动检查 " + path);
            return true;
        }

        internal static SafeFileHandle Pin(string directory)
        {
            const uint BackupSemantics = 0x02000000, OpenReparsePoint = 0x00200000;
            SafeFileHandle handle = CreateFile(directory, 0, FileShare.ReadWrite, IntPtr.Zero,
                FileMode.Open, BackupSemantics | OpenReparsePoint, IntPtr.Zero);
            if (handle.IsInvalid) throw new Win32Exception(Marshal.GetLastWin32Error());
            try
            {
                if (!Exists(directory, true)) throw new DirectoryNotFoundException(directory);
                return handle;
            }
            catch { handle.Dispose(); throw; }
        }

        private static IDisposable LockAt(string root)
        {
            if (!Exists(root, true)) return new MemoryStream();
            for (DirectoryInfo p = Directory.GetParent(root); p != null; p = p.Parent)
                Exists(p.FullName, true);
            using (Pin(root))
            {
                string name = IOPath.Combine(root, "connections.lock");
                Exists(name, false);
                try
                {
                    return new FileStream(name, FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None);
                }
                catch (IOException e)
                {
                    throw new IOException("无法锁定用户数据，请先退出所有正在运行的 ReefSSH 窗口。", e);
                }
            }
        }

        [DataContract]
        private sealed class Settings
        {
            [DataMember(Name = "download_dir")] public string Download { get; set; }
            [DataMember(Name = "plugin_source")] public Source Plugin { get; set; }
        }

        [DataContract]
        private sealed class Source
        {
            [DataMember(Name = "path")] public string Location { get; set; }
        }

        private static string FinalDirectory(string directory)
        {
            // Resolve e.g. DOS short names and SUBST drives to a common volume path.
            const uint VolumeNameGuid = 1;
            var buffer = new StringBuilder(32768);
            using (SafeFileHandle handle = Pin(directory))
            {
                uint size = GetFinalPathNameByHandle(handle, buffer, (uint)buffer.Capacity, VolumeNameGuid);
                if (size == 0 || size >= buffer.Capacity)
                    throw new IOException("无法核实目录位置，请手动检查 " + directory);
            }
            return buffer.ToString().TrimEnd('\\') + "\\";
        }

        private static void CheckLocation(string root, string location)
        {
            if (location == null) return;
            if (location.StartsWith(@"\\?\", StringComparison.Ordinal)) location = location.Substring(4);
            if (!Regex.IsMatch(location, @"\A[A-Za-z]:[\\/]") ||
                new DriveInfo(location.Substring(0, 1)).DriveType == DriveType.Network)
                throw new IOException("无法安全核对下载或插件路径，已保留用户数据。");
            string target = IOPath.GetFullPath(location);
            string current = IOPath.GetPathRoot(target);
            foreach (string part in target.Substring(current.Length).Split('\\'))
            {
                if (part.Length == 0) continue;
                current = IOPath.Combine(current, part);
                if (!Exists(current, true)) return;
            }
            if (FinalDirectory(target).StartsWith(FinalDirectory(root), StringComparison.OrdinalIgnoreCase))
                throw new IOException("下载或插件目录位于应用数据目录内，已保留用户数据。请手动检查 " + root);
        }

        private static void CheckSettings(string root, string config)
        {
            var serializer = new DataContractJsonSerializer(typeof(Settings));
            Settings settings;
            using (FileStream input = File.OpenRead(config))
                settings = (Settings)serializer.ReadObject(input);
            if (settings == null) throw new IOException("配置无法识别，已保留用户数据。");
            CheckLocation(root, settings.Download);
            if (settings.Plugin != null) CheckLocation(root, settings.Plugin.Location);
        }

        private enum Kind { Root, Transfers, Account, WebView, Profile }

        // Previous download locations may no longer be in connections.json. Restrict
        // WebView2 cleanup to known paths and file formats, even inside a valid profile.
        private static bool Is(string value, string alternatives)
        {
            return Regex.IsMatch(value, @"\A(?:" + alternatives + @")\z", RegexOptions.CultureInvariant);
        }

        private static bool ProfileDirectory(string path)
        {
            return Is(path,
                "AutoLaunchProtocolsComponent|BrowserMetrics|CertificateRevocation|component_crx_cache|" +
                "Crashpad(/attachments|/reports)?|Default|GPUPersistentCache(/DawnGraphiteCache(/[A-Z0-9]{32})?)?|" +
                "hyphen-data|MEIPreload|OriginTrials|PKIMetadata|ShaderCache|SmartScreen(/local|/RemoteData)?|" +
                "Speech Recognition|Subresource Filter(/Unindexed Rules)?|Trust Protection Lists|TrustTokenKeyCommitments|WidevineCdm|" +
                "Default/(AutofillAiModelCache|AutofillStrikeDatabase|blob_storage(/[a-f0-9-]{36})?|BudgetDatabase|" +
                "Cache(/Cache_Data(/index-dir)?|/No_Vary_Search)?|ClientCertificates|Code Cache(/(js|wasm)(/index-dir)?)?|" +
                "commerce_subscription_db|DawnGraphiteCache|DawnWebGPUCache|discount_infos_db|discounts_db|EdgeSessions|" +
                "Extension (Rules|Scripts|State)|Feature Engagement Tracker(/AvailabilityDB|/EventDB)?|GPUCache|" +
                "Local Storage(/leveldb)?|Network|optimization_guide_hint_cache_store|parcel_tracking_db|PersistentOriginTrials|" +
                "Session Storage|Sessions(_Encrypted)?|Shared Dictionary(/cache(/index-dir)?)?|shared_proto_db(/metadata)?|" +
                "Site Characteristics Database|Sync Data(/LevelDB)?)");
        }

        private static bool ProfileFile(string folder, string name)
        {
            switch (folder)
            {
                case "": return Is(name, "DevToolsActivePort|Last Version|Local State|Variations((Runtime|Safe)?SeedV2)?");
                case "BrowserMetrics": return Is(name, @"BrowserMetrics-[A-F0-9]+-[A-F0-9]+\.pma");
                case "component_crx_cache": return name == "metadata.json";
                case "Crashpad": return Is(name, @"metadata|settings\.dat|throttle_store\.dat");
                case "SmartScreen/local": return Is(name, "(download|uri)Cache_?");
                case "SmartScreen/RemoteData":
                    return Is(name, @"customSettings(_[A-F0-9]{32})?|edgeSettings(_[0-9.]+-[a-f0-9]{64})?|topTraffic(_[0-9]+)?");
                case "Default":
                    return Is(name, @"BookmarkMergedSurfaceOrdering|DIPS|README|(Secure )?Preferences(\.bak)?|" +
                        @"(settings|favorites)_diagnostic\.log|(declarative_performance_observer\.db|ExtensionActivityEdge|" +
                        "Favicons|History|Login Data( For Account)?|Network Action Predictor|Top Sites|Web Data)(-journal)?");
                case "Default/EdgeSessions": return name == "SessionRestoreLog";
                case "Default/Network":
                    return Is(name, "Network Persistent State|NetworkDataMigrated|SCT Auditing Pending Reports|Sdch Dictionaries|" +
                        "(Cookies|Device Bound Sessions|Reporting and NEL|ServerCertificate|Trust Tokens|Vpn Tokens)(-journal)?");
                case "Default/Shared Dictionary": return Is(name, "db(-journal)?");
            }
            if (folder.StartsWith("GPUPersistentCache/DawnGraphiteCache/", StringComparison.Ordinal))
                return Is(name, @"cache\.(db(-wal)?|journal)");
            if (folder.EndsWith("/index-dir", StringComparison.Ordinal)) return name == "the-real-index";
            if (Is(folder, "ShaderCache|Default/(Cache/Cache_Data|Code Cache/(js|wasm)|Shared Dictionary/cache|GPUCache|Dawn(Graphite|WebGPU)Cache)"))
                return Is(name, "data_[0-3]|index|[a-f0-9]{16}_[0-9]|f_[a-f0-9]{6}");
            return folder.StartsWith("Default/", StringComparison.Ordinal) &&
                Is(name, @"LOCK|LOG(\.old)?|CURRENT|MANIFEST-[0-9]{6,}|[0-9]{6,}\.(ldb|log)");
        }

        // Do not follow paths from the transfer journal, including partial downloads.
        private static Kind? Child(Kind parent, string name)
        {
            if (parent == Kind.Root && name == "transfers") return Kind.Transfers;
            if (parent == Kind.Root && name == "WebView") return Kind.WebView;
            if (parent == Kind.Transfers && Regex.IsMatch(name, @"\A[0-9a-f]{64}\z")) return Kind.Account;
            if (parent == Kind.WebView && name == "EBWebView") return Kind.Profile;
            return null;
        }

        private static bool Owned(Kind parent, string name)
        {
            if (parent == Kind.Root) return Regex.IsMatch(name, @"\Aconnections\.[0-9]+\.[0-9]+\.new\z");
            if (parent == Kind.Account)
                return Regex.IsMatch(name, @"\A[0-9a-f]{32}\.(json|lock|q[01]|new-[0-9a-f]{32})\z");
            return false;
        }

        private static bool Clean(string dir, Kind parent, string profilePath = "")
        {
            bool empty = true;
            foreach (string item in Directory.GetFileSystemEntries(dir))
            {
                string name = IOPath.GetFileName(item);
                if (parent == Kind.Root && (name == "connections.lock" || name == "connections.json")) continue;
                FileAttributes flags = File.GetAttributes(item);
                if ((flags & FileAttributes.ReparsePoint) != 0 || name != name.TrimEnd(' ', '.'))
                {
                    empty = false;
                    continue;
                }
                if ((flags & FileAttributes.Directory) == 0)
                {
                    if (parent == Kind.Profile ? ProfileFile(profilePath, name) : Owned(parent, name)) File.Delete(item);
                    else empty = false;
                    continue;
                }
                Kind? child = Child(parent, name);
                string nextPath = "";
                if (parent == Kind.Profile)
                {
                    nextPath = profilePath.Length == 0 ? name : profilePath + "/" + name;
                    if (ProfileDirectory(nextPath)) child = Kind.Profile;
                }
                if (!child.HasValue) { empty = false; continue; }
                bool remove;
                using (Pin(item))
                {
                    // The parent folder alone is insufficient evidence of a WebView2 profile.
                    if (parent == Kind.WebView && !Exists(IOPath.Combine(item, "Local State"), false))
                    {
                        empty = false;
                        continue;
                    }
                    remove = Clean(item, child.Value, nextPath);
                }
                if (remove) Directory.Delete(item, false);
                else empty = false;
            }
            return empty;
        }

        private static void DeleteAt(string root)
        {
            if (!Exists(root, true)) return;
            bool empty;
            using (Pin(root))
            {
                string lease = IOPath.Combine(root, "connections.lock");
                using (LockAt(root))
                {
                    string config = IOPath.Combine(root, "connections.json");
                    bool hasConfig = Exists(config, false);
                    if (hasConfig) CheckSettings(root, config);
                    empty = Clean(root, Kind.Root);
                    if (hasConfig) File.Delete(config);
                }
                if (Exists(lease, false) && new FileInfo(lease).Length == 0) File.Delete(lease);
                else empty = false;
            }
            if (empty) Directory.Delete(root, false);
            else throw new IOException("已保留无法确认归属的文件或链接，请手动检查 " + root);
        }

#if SELFTEST
        internal static void SelfTest(string temporaryRoot)
        {
            // The caller already provides a unique empty scratch directory.
            string root = IOPath.Combine(temporaryRoot, "data-test");
            using (LockAt(root)) { }
            if (Directory.Exists(root)) throw new Exception("Missing data directory was created.");
            string profile = IOPath.Combine(root, "WebView", "EBWebView");
            string account = IOPath.Combine(root, "transfers", new string('a', 64));
            string config = IOPath.Combine(root, "connections.json");
            Directory.CreateDirectory(profile);
            Directory.CreateDirectory(account);
            File.WriteAllText(IOPath.Combine(profile, "Local State"), "{}");
            File.WriteAllText(IOPath.Combine(account, new string('b', 32) + ".json"), "{}");
            File.WriteAllText(config, "{}");
            using (LockAt(root))
            {
                bool refused = false;
                try { DeleteAt(root); } catch (IOException) { refused = true; }
                if (!refused || !File.Exists(config)) throw new Exception("Concurrent cleanup was allowed.");
            }
            string download = IOPath.Combine(profile, "download.txt");
            File.WriteAllText(download, "keep me");
            using (FileStream stream = File.Create(config))
                new DataContractJsonSerializer(typeof(Settings)).WriteObject(stream, new Settings { Download = profile });
            try { DeleteAt(root); } catch (IOException) { }
            if (!File.Exists(config) || !File.Exists(download)) throw new Exception("Lost protected download.");
            using (FileStream stream = File.Create(config))
                new DataContractJsonSerializer(typeof(Settings)).WriteObject(stream,
                    new Settings { Plugin = new Source { Location = profile } });
            try { DeleteAt(root); } catch (IOException) { }
            if (!File.Exists(config) || !File.Exists(download)) throw new Exception("Lost protected plugin.");
            string cache = IOPath.Combine(profile, "Default", "Cache", "Cache_Data");
            Directory.CreateDirectory(cache);
            string personal = IOPath.Combine(cache, "report.txt");
            string index = IOPath.Combine(cache, "index");
            File.WriteAllText(personal, "keep me");
            File.WriteAllText(index, "browser cache");
            File.WriteAllText(config, "{}"); // The user subsequently changed the download directory.
            try { DeleteAt(root); } catch (IOException) { }
            if (!File.Exists(personal) || !File.Exists(download) || File.Exists(index) || File.Exists(config))
                throw new Exception("Unexpected cleanup of a former download location.");
            File.Delete(personal);
            File.Delete(download);
            File.WriteAllText(IOPath.Combine(profile, "Local State"), "{}");
            File.WriteAllText(config, "{}");
            string unknown = IOPath.Combine(root, "personal.txt");
            File.WriteAllText(unknown, "keep me");
            try { DeleteAt(root); } catch (IOException) { }
            if (!File.Exists(unknown) || File.Exists(config) || Directory.Exists(profile) || Directory.Exists(account))
                throw new Exception("Unexpected data cleanup result.");
            File.Delete(unknown);
            DeleteAt(root);
            if (Directory.Exists(root)) throw new Exception("Data cleanup failed.");
        }
#endif
    }
}
