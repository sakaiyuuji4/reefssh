using System;
using System.Collections.Generic;
using System.IO;
using System.Reflection;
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
                UserData.SelfTest(root);
                Check(Directory.GetFileSystemEntries(root).Length == 0, "Unexpected test files remain.");
                Console.WriteLine("Windows installation paths, extraction, removal and data protection verified.");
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
