using System;
using System.Collections.Generic;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Security.Cryptography;

namespace ReefSetup
{
    // Run during packaging only. Never invoke the installer, launcher or uninstaller.
    internal static class Verify
    {
        private static int Main(string[] args)
        {
            try
            {
                if (args.Length != 3) throw new ArgumentException("Verify.exe <Setup.exe> <dist> <empty directory>");
                string dist = Path.GetFullPath(args[1]);
                string root = Path.GetFullPath(args[2]);
                Check(Directory.GetFileSystemEntries(root).Length == 0, "Test directory must be empty.");
                Check((File.GetAttributes(root) & FileAttributes.ReparsePoint) == 0, "Test directory must not be a link.");

                var files = new List<string> { "ReefSSH.exe", "LICENSE", "THIRD-PARTY-NOTICES.txt", "Uninstall.exe" };
                Assembly setup = Assembly.Load(File.ReadAllBytes(args[0]));
                Assembly harness = Assembly.GetExecutingAssembly();
                CheckNames(setup.GetManifestResourceNames(), files, "installer resources");
                CheckNames(harness.GetManifestResourceNames(), files, "verifier resources");
                var hashes = new Dictionary<string, string>();
                foreach (string file in files)
                {
                    string hash = Hash(setup.GetManifestResourceStream(file));
                    Check(hash == Hash(harness.GetManifestResourceStream(file)), "Verifier mismatch: " + file);
                    if (file != "Uninstall.exe")
                        Check(hash == Hash(File.OpenRead(Path.Combine(dist, file))), "Distribution mismatch: " + file);
                    hashes.Add(file, hash);
                }
                Console.WriteLine("Setup resources and SHA-256 hashes verified.");

                CheckPaths();
                CheckExtraction(root, hashes, false);
                CheckExtraction(root, hashes, true);
                CheckUpgrade(root, hashes, false);
                CheckUpgrade(root, hashes, true);
                UserData.SelfTest(root);
                Check(Directory.GetFileSystemEntries(root).Length == 0, "Unexpected test files remain.");
                Console.WriteLine("Windows installation paths, extraction, upgrade, rollback, removal and data protection verified.");
                return 0;
            }
            catch (Exception error)
            {
                Console.Error.WriteLine("Windows installer verification failed: " + error);
                return 1;
            }
        }

        private static void Check(bool condition, string message)
        {
            if (!condition) throw new InvalidOperationException(message);
        }

        private static string Hash(Stream stream)
        {
            using (stream)
            using (var sha = SHA256.Create())
                return BitConverter.ToString(sha.ComputeHash(stream));
        }

        private static void CheckNames(string[] actual, List<string> expected, string context)
        {
            Check(actual.Length == expected.Count && new HashSet<string>(actual).SetEquals(expected),
                "Unexpected " + context + ": " + String.Join(", ", actual));
        }

        private static void ExpectRejected(string path, bool all)
        {
            try { Engine.Validate(path, all); }
            catch (Exception) { return; }
            throw new InvalidOperationException("Unsafe path accepted: " + path + " (all=" + all + ")");
        }

        private static void CheckPaths()
        {
            Check(!Engine.SelectAllUsers(null, null, null), "A fresh install must default to current user.");
            Check(Engine.SelectAllUsers(null, "machine", null), "Missed machine installation.");
            Check(!Engine.SelectAllUsers("user", "machine", null), "The current installation should win.");
            Check(Engine.SelectAllUsers("user", "machine", true), "Explicit machine installation ignored.");
            ExpectFailure(delegate { Engine.SelectAllUsers(null, "machine", false); }, "missing requested scope");
            foreach (bool all in new[] { false, true })
            {
                string path = Engine.DefaultPath(all);
                string validated = Engine.Validate(path, all);
                Check(String.Equals(validated, Path.GetFullPath(path), StringComparison.OrdinalIgnoreCase)
                    && String.Equals(Path.GetFileName(validated), "ReefSSH", StringComparison.OrdinalIgnoreCase),
                    "Invalid default installation path: " + path);
                ExpectRejected(Path.Combine(Environment.SystemDirectory, "ReefSSH"), all);
                ExpectRejected(UserData.Path, all);
                ExpectRejected(Path.Combine(UserData.Path, "ReefSSH"), all);
            }
            string profile = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            // A shared string prefix is insufficient to establish profile containment.
            ExpectRejected(Path.Combine(profile + "-other", "ReefSSH"), false);
        }

        private static void ExpectFailure(Action action, string reason)
        {
            try { action(); }
            catch (IOException) { return; }
            throw new InvalidOperationException("Upgrade accepted " + reason);
        }

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool CreateHardLink(string name, string existing, IntPtr security);

        private static void CheckUpgrade(string root, Dictionary<string, string> hashes, bool all)
        {
            // Use private files and a mock registration commit. No installer, registry
            // writes, user settings or real installed executables are involved.
            string container = Path.Combine(root, all ? "machine upgrade" : "user upgrade");
            string parent = container;
            if (all)
            {
                int pad = 200 - Path.Combine(parent, "x", "ReefSSH").Length + 1;
                if (pad > 0) parent = Path.Combine(parent, new string('x', pad));
            }
            string directory = Path.Combine(parent, "ReefSSH");
            string stage = Engine.UpgradeStage(directory);
            Directory.CreateDirectory(directory);
            Directory.CreateDirectory(stage);
            Engine.RequireEmpty(directory);
            Engine.Extract(directory, all);
            Engine.Extract(stage, all);
            string exe = Path.Combine(directory, "ReefSSH.exe");
            string license = Path.Combine(directory, "LICENSE");
            string personal = Path.Combine(directory, "notes.txt");
            string plugins = Path.Combine(directory, "plugins");
            Directory.CreateDirectory(plugins);
            string plugin = Path.Combine(plugins, "plugin.json");
            File.WriteAllText(personal, "personal text");
            File.WriteAllText(plugin, "external plugin");
            ExpectFailure(delegate { Engine.RequireEmpty(directory); }, "an unregistered non-empty directory");
            var previous = new Version(Assembly.GetExecutingAssembly().GetName().Version.ToString(3));
            bool committed = false;
            Action commit = delegate { committed = true; };
            Action upgrade = delegate { Engine.ReplacePayload(directory, stage, all, previous, commit); };
            ExpectFailure(delegate { Engine.ReplacePayload(directory, stage, !all, previous, commit); }, "wrong scope");
            ExpectFailure(delegate { Engine.ReplacePayload(directory, stage, all, new Version(0, 0, 0), commit); },
                "wrong uninstaller version");
            using (File.OpenRead(exe)) ExpectFailure(upgrade, "a busy executable");
            string saved = Path.Combine(parent, "saved");
            File.Move(exe, saved);
            File.Copy(Assembly.GetExecutingAssembly().Location, exe);
            ExpectFailure(upgrade, "an unrelated executable");
            File.Delete(exe);
            File.Move(saved, exe);
            if (CreateHardLink(saved, license, IntPtr.Zero))
            {
                ExpectFailure(upgrade, "a hard-linked payload");
                File.Delete(saved);
            }
            else
            {
                int error = Marshal.GetLastWin32Error();
                if ((error != 1 && error != 5 && error != 50) || Environment.GetEnvironmentVariable("CI") == "true")
                    throw new System.ComponentModel.Win32Exception(error);
                Console.WriteLine("Hard-link fixture unavailable on this build volume (error {0}).", error);
            }
            Check(!committed, "Refused upgrade committed registry changes.");

            // Distinguish every old file from its staged replacement.
            var old = new Dictionary<string, string>();
            foreach (string name in hashes.Keys)
            {
                string path = Path.Combine(directory, name);
                File.AppendAllText(path, "prior payload");
                old.Add(name, Hash(File.OpenRead(path)));
            }
            using (UserData.Pin(directory))
            using (UserData.Pin(stage))
            {
                string staged = Path.Combine(stage, "LICENSE");
                File.Move(staged, saved);
                ExpectFailure(upgrade, "an interrupted file swap");
                File.Move(saved, staged);
                foreach (var pair in old)
                    Check(Hash(File.OpenRead(Path.Combine(directory, pair.Key))) == pair.Value, "Incomplete file rollback.");
                bool reachedCommit = false;
                ExpectFailure(delegate {
                    Engine.ReplacePayload(directory, stage, all, previous, delegate {
                        reachedCommit = true;
                        throw new IOException("Simulated registry failure");
                    });
                }, "a failed registration");
                Check(reachedCommit && !committed, "Did not exercise a failed commit.");
                foreach (var pair in old)
                    Check(Hash(File.OpenRead(Path.Combine(directory, pair.Key))) == pair.Value, "Incomplete commit rollback.");
                upgrade();
            }
            Check(committed, "Upgrade did not commit.");
            foreach (var pair in hashes)
                Check(Hash(File.OpenRead(Path.Combine(directory, pair.Key))) == pair.Value, "Wrong upgraded payload.");
            Check(File.ReadAllText(Path.Combine(directory, "ReefSSH.install")) == (all ? "all" : "current"),
                "Upgrade changed the installation scope.");
            Check(File.ReadAllText(personal) == "personal text" && File.ReadAllText(plugin) == "external plugin",
                "Upgrade changed user content.");
            File.Delete(personal);
            File.Delete(plugin);
            Directory.Delete(plugins);
            Engine.RemoveFiles(directory);
            Engine.RemoveFiles(stage);
            Directory.Delete(parent);
            if (parent != container) Directory.Delete(container);
        }

        private static void CheckExtraction(string root, Dictionary<string, string> hashes, bool all)
        {
            string scope = all ? "all" : "current";
            string parent = Path.Combine(root, scope);
            string directory = Path.Combine(parent, "ReefSSH");
            Directory.CreateDirectory(directory);
            Engine.Extract(directory, all);
            var files = new List<string>(hashes.Keys) { "ReefSSH.install" };
            CheckNames(Array.ConvertAll(Directory.GetFileSystemEntries(directory), Path.GetFileName),
                files, scope + " extracted files");
            Check(File.ReadAllText(Path.Combine(directory, "ReefSSH.install")).Trim() == scope, "Wrong install marker.");
            foreach (var file in hashes)
                Check(Hash(File.OpenRead(Path.Combine(directory, file.Key))) == file.Value, "Extraction mismatch: " + file.Key);
            Assembly uninstall = Assembly.Load(File.ReadAllBytes(Path.Combine(directory, "Uninstall.exe")));
            Check(uninstall.GetManifestResourceNames().Length == 0, "Uninstaller embeds a payload.");

            string personal = Path.Combine(directory, "notes.txt");
            string nested = Path.Combine(directory, "plugins", "LICENSE");
            Directory.CreateDirectory(Path.GetDirectoryName(nested));
            File.WriteAllText(personal, "keep");
            File.WriteAllText(nested, "keep nested");
            Engine.RemoveFiles(directory);
            Check(File.ReadAllText(personal) == "keep" && File.ReadAllText(nested) == "keep nested",
                "Removal changed user content.");
            string notice = Engine.RetainedFilesNotice(directory);
            Check(notice != null && notice.Contains(directory) && notice.Contains("plugins"),
                "Missing retained plugin location or reinstall hint.");
            File.Delete(personal);
            File.Delete(nested);
            Directory.Delete(Path.GetDirectoryName(nested));
            Check(Directory.GetFileSystemEntries(directory).Length == 0, "Removal left packaged files behind.");
            Directory.Delete(directory);
            Check(Engine.RetainedFilesNotice(directory) == null, "Unexpected leftover files notice.");
            Directory.Delete(parent);
        }
    }
}
