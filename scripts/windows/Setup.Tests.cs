using System;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Runtime.InteropServices.ComTypes;
using System.Text;

internal static class SetupTests
{
    static void Require(bool condition, string message)
    {
        if (!condition) throw new Exception(message);
    }

    static Process ExitedProcess()
    {
        bool windows = Environment.OSVersion.Platform == PlatformID.Win32NT;
        var child = Process.Start(new ProcessStartInfo(windows
                ? Path.Combine(Environment.SystemDirectory, "cmd.exe") : "/bin/sh",
                windows ? "/d /c exit 23" : "-c \"exit 23\"") {
            UseShellExecute = false, CreateNoWindow = true
        });
        child.WaitForExit();
        return child;
    }

    static void CheckFailedStart(string sandbox)
    {
        string logs = Path.Combine(sandbox, "logs");
        CheckExitDiagnostics(sandbox, false);
        Directory.CreateDirectory(logs);
        CheckExitDiagnostics(sandbox, false);
        File.WriteAllText(Path.Combine(logs, "agent.log"), "previous startup");
        CheckExitDiagnostics(sandbox, true);
    }

    static void CheckExitDiagnostics(string sandbox, bool hasLogs)
    {
        using (var child = ExitedProcess())
        {
            try
            {
                Setup.WaitForAgent(child, Path.Combine(sandbox, "lanlink-agent.exe"),
                    "http://127.0.0.1:38761", sandbox);
                throw new Exception("Accepted an exited process without a running instance");
            }
            catch (IOException ex)
            {
                Require(ex.Message.Contains("23") && ex.Message.Contains("38761"), "Missing startup diagnostics");
                Require(ex.Message.Contains(Path.Combine(sandbox, "logs")) == hasLogs,
                    "Log guidance does not match the available files");
            }
        }
    }

    static void CheckShortcut(string sandbox, string launcher)
    {
        Require(File.Exists(launcher), "Missing native launcher");
        if (Environment.OSVersion.Platform != PlatformID.Win32NT) return;
        string path = Path.Combine(sandbox, "LANLink.lnk");
        try { Setup.SaveShortcut(launcher, path); }
        catch (Exception ex)
        {
            throw new IOException("Could not save test Start Menu link: " + path + " -> " + launcher, ex);
        }
        var link = Setup.NewShellLink();
        try
        {
            ((IPersistFile)link).Load(path, 0);
            var target = new StringBuilder(32768);
            var args = new StringBuilder(512);
            var workingDir = new StringBuilder(32768);
            var icon = new StringBuilder(32768);
            int iconIndex;
            link.GetPath(target, target.Capacity, IntPtr.Zero, 4); // SLGP_RAWPATH
            link.GetArguments(args, args.Capacity);
            link.GetWorkingDirectory(workingDir, workingDir.Capacity);
            link.GetIconLocation(icon, icon.Capacity, out iconIndex);
            Require(string.Equals(target.ToString(), launcher, StringComparison.OrdinalIgnoreCase)
                && args.ToString() == "--open"
                && string.Equals(workingDir.ToString(), Path.GetDirectoryName(launcher), StringComparison.OrdinalIgnoreCase)
                && string.Equals(icon.ToString(), launcher, StringComparison.OrdinalIgnoreCase) && iconIndex == 0,
                "Start Menu link does not open the native launcher with the correct path, arguments, and icon");
        }
        finally { Marshal.FinalReleaseComObject(link); }
    }

    static void CheckHomePage(string url, string indexPath)
    {
        byte[] expected = File.ReadAllBytes(indexPath);
        var request = (HttpWebRequest)WebRequest.Create(url + "/");
        request.Proxy = null;
        request.AllowAutoRedirect = false;
        request.Timeout = request.ReadWriteTimeout = 3000;
        using (var response = (HttpWebResponse)request.GetResponse())
        using (var reader = new BinaryReader(response.GetResponseStream()))
            Require(response.StatusCode == HttpStatusCode.OK && expected.Length > 0 &&
                expected.SequenceEqual(reader.ReadBytes(expected.Length + 1)),
                "The installed Agent did not serve its packaged index.html at /");
    }

    static void CheckDesktopCache(string install, string current)
    {
        string original = Path.Combine(current, Setup.DesktopShell);
        string first = Setup.CacheDesktopShell(current, install);
        Require(Path.GetDirectoryName(Path.GetDirectoryName(first)) == Path.Combine(install, ".desktop") &&
            File.ReadAllText(first) == File.ReadAllText(original), "Window cache still depends on current");
        Require(Setup.CacheDesktopShell(current, install) == first, "Unchanged shell created a new cache entry");
        File.WriteAllText(first, "damaged");
        Require(Setup.CacheDesktopShell(current, install) == first && File.ReadAllText(first) == File.ReadAllText(original),
            "Did not repair damaged window cache");
        File.WriteAllText(original, "new window");
        string next = Setup.CacheDesktopShell(current, install);
        Require(first != next && File.ReadAllText(next) == "new window", "Updated window reused its old executable");
    }

    static void CheckLegacyUpgrade(string source, string sandbox)
    {
        string install = Path.Combine(sandbox, "旧版 LANLink");
        string current = Path.Combine(install, "current");
        Directory.CreateDirectory(Path.Combine(current, "web"));
        File.WriteAllText(Path.Combine(current, "web", "index.html"), "old web");
        File.WriteAllText(Path.Combine(current, "lanlink-agent.exe"), "old Agent");
        File.WriteAllText(Path.Combine(install, "Launch.ps1"), "old launcher");
        string resume;
        try
        {
            Setup.UpgradeInstalled(source, install, delegate { throw new IOException("shortcut failed"); }, delegate {}, out resume);
            throw new Exception("Ignored upgrade failure");
        }
        catch (IOException) {}
        Require(File.ReadAllText(Path.Combine(current, "lanlink-agent.exe")) == "old Agent" &&
            File.ReadAllText(Path.Combine(install, "Launch.ps1")) == "old launcher" &&
            !File.Exists(Path.Combine(install, "LANLink.exe")), "Failed upgrade did not restore the existing version");
        try
        {
            Setup.UpgradeInstalled(source, install, delegate { throw new Exception("Shortcut published before verification"); },
                delegate { throw new IOException("new window did not start"); }, out resume);
            throw new Exception("Accepted a version that could not open its window");
        }
        catch (IOException) {}
        Require(File.ReadAllText(Path.Combine(current, "web", "index.html")) == "old web" &&
            File.ReadAllText(Path.Combine(install, "Launch.ps1")) == "old launcher",
            "An unsuccessful trial launch did not restore the previous installation");
        Setup.UpgradeInstalled(source, install, launcher => CheckShortcut(sandbox, launcher), delegate {}, out resume);
        Require(File.Exists(Path.Combine(current, Setup.DesktopShell)) &&
            File.ReadAllText(Path.Combine(install, "Launch.ps1")) == "Launch.ps1",
            "Upgrading a browser-only installation lost its desktop launcher");
    }

    static void CheckInstalledAgent(string source, string install, string sandbox)
    {
        string data = Path.Combine(sandbox, "用户 数据");
        Setup.InstallFresh(source, install, launcher => CheckShortcut(sandbox, launcher));
        string current = Path.Combine(install, "current");
        string binary = Path.Combine(current, "lanlink-agent.exe");
        var portProbe = new TcpListener(IPAddress.Loopback, 0);
        portProbe.Start();
        int port = ((IPEndPoint)portProbe.LocalEndpoint).Port;
        portProbe.Stop();
        string url = "http://127.0.0.1:" + port;
        using (var child = Process.Start(new ProcessStartInfo(binary,
                "--web-dir \"" + Path.Combine(current, "web") + "\" --data-dir \"" + data +
                "\" --http-port " + port + " --tcp-port 0 --no-mdns") {
            WorkingDirectory = current, UseShellExecute = false, CreateNoWindow = true
        }))
        {
            try
            {
                Setup.WaitForAgent(child, binary, url, data);
                CheckHomePage(url, Path.Combine(current, "web", "index.html"));
                // A simultaneous launch may lose the data lock while the installed instance serves the page.
                using (var other = ExitedProcess()) Setup.WaitForAgent(other, binary, url, data);
            }
            finally
            {
                if (!child.HasExited) child.Kill();
                child.WaitForExit();
            }
        }
    }

    [STAThread]
    public static void Main(string[] args)
    {
        Require(args.Length <= 2, "Expected optional package directory and installation directory");
        if (args.Length > 0 && Environment.OSVersion.Platform != PlatformID.Win32NT)
            throw new PlatformNotSupportedException("The extracted Windows package test requires Windows");
        string sandbox = Path.Combine(Path.GetTempPath(), "lanlink-setup-" + Guid.NewGuid());
        string source = Path.Combine(sandbox, "解压 文件");
        string install = Path.Combine(sandbox, "安装 目录");
        string current = Path.Combine(install, "current");
        try
        {
            CheckFailedStart(sandbox);
            if (args.Length > 0)
            {
                string packageInstall = args.Length == 2 ? Path.GetFullPath(args[1]) : Path.Combine(sandbox, "程序 安装");
                CheckInstalledAgent(Path.GetFullPath(args[0]), packageInstall, sandbox);
                Console.WriteLine("Installed Agent served its packaged home page from " + packageInstall);
            }
            Directory.CreateDirectory(Path.Combine(source, "web", "assets"));
            File.WriteAllText(Path.Combine(source, "web", "assets", "main.js"), "offline");
            File.WriteAllText(Path.Combine(source, "web", "index.html"), "LANLink");
            foreach (string name in new[] { "lanlink-agent.exe", "LANLink-Setup.exe", "Launch.ps1",
                "Uninstall.ps1", "Install.ps1", "lanlink.ico" })
                File.WriteAllText(Path.Combine(source, name), name);
            // WScript.Shell must receive a real Windows executable, not a text file
            // with an .exe suffix. The extracted ZIP test already uses the shipped setup.
            if (Environment.OSVersion.Platform == PlatformID.Win32NT)
                File.Copy(typeof(SetupTests).Assembly.Location, Path.Combine(source, "LANLink-Setup.exe"), true);
            File.WriteAllText(Path.Combine(source, "unrelated.txt"), "ignore");
            // A Windows Explorer preview can extract just the clicked executable.
            try { Setup.InstallFresh(source, install, delegate {}); throw new Exception("Accepted incomplete ZIP"); }
            catch (FileNotFoundException) {}
            Require(!Directory.Exists(current), "Published an incomplete ZIP");
            File.WriteAllText(Path.Combine(source, "LICENSE"), "MIT");
            File.WriteAllText(Path.Combine(source, "web-files.json"),
                "{\"index.html\":7,\"assets/main.js\":7,\"assets/lazy.js\":4}");
            try { Setup.InstallFresh(source, install, delegate {}); throw new Exception("Accepted missing desktop window"); }
            catch (FileNotFoundException) {}
            File.WriteAllText(Path.Combine(source, Setup.DesktopShell), "desktop window");
            string lazy = Path.Combine(source, "web", "assets", "lazy.js");
            try { Setup.InstallFresh(source, install, delegate {}); throw new Exception("Accepted missing dynamic chunk"); }
            catch (IOException) {}
            File.WriteAllText(lazy, "ab");
            try { Setup.InstallFresh(source, install, delegate {}); throw new Exception("Accepted truncated chunk"); }
            catch (IOException) {}
            Require(!Directory.Exists(install), "Published a broken website");
            File.WriteAllText(lazy, "test");
            CheckLegacyUpgrade(source, sandbox);
            try
            {
                Setup.InstallFresh(source, install, delegate { throw new IOException("shortcut failed"); });
                throw new Exception("Ignored shortcut failure");
            }
            catch (IOException) {}
            Require(!Directory.Exists(current), "Published an unusable installation");
            Setup.InstallFresh(source, install, launcher => CheckShortcut(sandbox, launcher));
            Require(Setup.HasPayload(current), "Cannot launch installed payload");
            CheckDesktopCache(install, current);
            string stable = Path.Combine(install, "LANLink.exe");
            string updated = Path.Combine(current, "LANLink-Setup.exe");
            Require(Setup.UpdatedLauncher(install, current, stable) == updated, "Shortcut ignores updated launcher");
            Require(Setup.UpdatedLauncher(install, current, updated) == null, "Updated launcher recursively opens itself");
            File.Delete(updated);
            Require(Setup.UpdatedLauncher(install, current, stable) == null && Setup.HasPayload(current),
                "Cannot open a version that predates native setup");
            Require(File.ReadAllText(Path.Combine(current, "web", "assets", "main.js")) == "offline",
                "Missing web assets");
            Require(!File.Exists(Path.Combine(current, "unrelated.txt")), "Copied an unrelated file");
            File.WriteAllText(Path.Combine(current, "lanlink-agent.exe"), "existing");
            try { Setup.InstallFresh(source, install, delegate {}); throw new Exception("Overwrote installed application"); }
            catch (IOException) {}
            Require(File.ReadAllText(Path.Combine(current, "lanlink-agent.exe")) == "existing",
                "Modified an existing installation");
            string previous = Path.Combine(install, ".previous");
            Directory.Move(current, previous);
            Directory.CreateDirectory(current);
            Setup.RestorePrevious(install);
            Require(Setup.HasPayload(current) && !Directory.Exists(previous), "Did not restore interrupted update");
            Directory.CreateDirectory(previous);
            File.WriteAllText(Path.Combine(previous, ".committed"), "");
            Setup.RestorePrevious(install);
            Require(Setup.HasPayload(current), "Rolled back committed update");
            Console.WriteLine("Windows installer payload, retry, and recovery checks passed");
        }
        finally
        {
            if (Directory.Exists(sandbox)) Directory.Delete(sandbox, true);
        }
    }
}
