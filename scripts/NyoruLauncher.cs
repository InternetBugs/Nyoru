using System;
using System.Diagnostics;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Security.Cryptography;
using System.Text.RegularExpressions;
using System.Windows.Forms;

[assembly: AssemblyTitle("Nyoru Desktop")]
[assembly: AssemblyProduct("Nyoru")]

internal static class NyoruLauncher
{
    private static Stream Resource(string name)
    {
        return Assembly.GetExecutingAssembly().GetManifestResourceStream(name);
    }

    private static void Verify(string directory, string[] checksums)
    {
        using (var sha = SHA256.Create())
        {
            foreach (string line in checksums)
            {
                string path = Path.Combine(directory, line.Substring(66));
                using (var file = File.OpenRead(path))
                {
                    string digest = BitConverter.ToString(sha.ComputeHash(file)).Replace("-", "");
                    if (digest != line.Substring(0, 64))
                        throw new InvalidDataException("Nyoru 组件校验失败，请检查程序缓存目录 " + directory);
                }
            }
        }
    }

    private static string Prepare()
    {
        string local = Environment.GetEnvironmentVariable("LOCALAPPDATA");
        if (String.IsNullOrEmpty(local) || !Path.IsPathRooted(local))
            throw new InvalidOperationException("找不到本机应用数据目录。");

        string package, build;
        string[] checksums;
        using (var manifest = new StreamReader(Resource("manifest")))
        {
            package = manifest.ReadLine();
            build = manifest.ReadLine();
            checksums = manifest.ReadToEnd().Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries);
        }

        // Only executables and assets are versioned. The client chooses its usual data directory.
        string cache = Path.Combine(local, "Nyoru", "app");
        string deployed = Path.Combine(cache, build);
        if (!Directory.Exists(deployed))
        {
            string staging = Path.Combine(cache, Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(staging);
            try
            {
                using (var data = Resource("application"))
                using (var zip = new ZipArchive(data, ZipArchiveMode.Read))
                    zip.ExtractToDirectory(staging);

                string app = Path.Combine(staging, package);
                Verify(app, checksums);
                try
                {
                    Directory.Move(app, deployed);
                    return deployed;
                }
                catch (IOException)
                {
                    // A concurrent launch may have installed the same package.
                    if (!Directory.Exists(deployed)) throw;
                }
            }
            finally
            {
                Directory.Delete(staging, true);
            }
        }
        Verify(deployed, checksums);
        return deployed;
    }

    [STAThread]
    private static int Main(string[] args)
    {
        try
        {
            string app = Prepare();
            var start = new ProcessStartInfo(Path.Combine(app, "Nyoru Desktop.exe"));
            start.WorkingDirectory = app;
            start.UseShellExecute = false;
            start.EnvironmentVariables.Remove("NYORU_TOKEN");
            start.EnvironmentVariables.Remove("NYORU_SERVICE_DIR");
            if (args.Length == 1 && args[0] == "--hidden")
                start.WindowStyle = ProcessWindowStyle.Hidden;
            if (args.Length == 1 && args[0].Length < 32000 && Regex.IsMatch(args[0], @"\Anyoru://pair/[a-zA-Z0-9_-]+\z"))
                start.Arguments = args[0];
            using (Process.Start(start)) { }
            return 0;
        }
        catch (Exception error)
        {
            MessageBox.Show(error.Message, "Nyoru", MessageBoxButtons.OK, MessageBoxIcon.Error);
            return 1;
        }
    }
}
