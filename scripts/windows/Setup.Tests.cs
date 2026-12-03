using System;
using System.Diagnostics;
using System.IO;
using System.Net;
using System.Net.Sockets;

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

    static void CheckInstalledAgent(string source, string sandbox)
    {
        string install = Path.Combine(sandbox, "程序 安装");
        string data = Path.Combine(sandbox, "用户 数据");
        Setup.InstallFresh(source, install, delegate {});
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

    public static void Main(string[] args)
    {
        string sandbox = Path.Combine(Path.GetTempPath(), "lanlink-setup-" + Guid.NewGuid());
        string source = Path.Combine(sandbox, "解压 文件");
        string install = Path.Combine(sandbox, "安装 目录");
        string current = Path.Combine(install, "current");
        try
        {
            CheckFailedStart(sandbox);
            if (args.Length == 1 && Environment.OSVersion.Platform == PlatformID.Win32NT)
                CheckInstalledAgent(Path.GetFullPath(args[0]), sandbox);
            Directory.CreateDirectory(Path.Combine(source, "web", "assets"));
            File.WriteAllText(Path.Combine(source, "web", "assets", "main.js"), "offline");
            File.WriteAllText(Path.Combine(source, "web", "index.html"), "LANLink");
            foreach (string name in new[] { "lanlink-agent.exe", "LANLink-Setup.exe", "Launch.ps1",
                "Uninstall.ps1", "Install.ps1", "lanlink.ico" })
                File.WriteAllText(Path.Combine(source, name), name);
            File.WriteAllText(Path.Combine(source, "unrelated.txt"), "ignore");
            // A Windows Explorer preview can extract just the clicked executable.
            try { Setup.InstallFresh(source, install, delegate {}); throw new Exception("Accepted incomplete ZIP"); }
            catch (FileNotFoundException) {}
            Require(!Directory.Exists(current), "Published an incomplete ZIP");
            File.WriteAllText(Path.Combine(source, "LICENSE"), "MIT");
            File.WriteAllText(Path.Combine(source, "web-files.json"),
                "{\"index.html\":7,\"assets/main.js\":7,\"assets/lazy.js\":4}");
            string lazy = Path.Combine(source, "web", "assets", "lazy.js");
            try { Setup.InstallFresh(source, install, delegate {}); throw new Exception("Accepted missing dynamic chunk"); }
            catch (IOException) {}
            File.WriteAllText(lazy, "ab");
            try { Setup.InstallFresh(source, install, delegate {}); throw new Exception("Accepted truncated chunk"); }
            catch (IOException) {}
            Require(!Directory.Exists(install), "Published a broken website");
            File.WriteAllText(lazy, "test");
            try
            {
                Setup.InstallFresh(source, install, delegate { throw new IOException("shortcut failed"); });
                throw new Exception("Ignored shortcut failure");
            }
            catch (IOException) {}
            Require(!Directory.Exists(current), "Published an unusable installation");
            Setup.InstallFresh(source, install, delegate(string launcher) {
                Require(File.Exists(launcher), "Missing native launcher");
                if (Environment.OSVersion.Platform == PlatformID.Win32NT)
                {
                    string path = Path.Combine(sandbox, "LANLink.lnk");
                    Setup.SaveShortcut(launcher, path);
                    dynamic shell = Activator.CreateInstance(Type.GetTypeFromProgID("WScript.Shell", true));
                    dynamic link = shell.CreateShortcut(path);
                    Require(string.Equals((string)link.TargetPath, launcher, StringComparison.OrdinalIgnoreCase)
                        && (string)link.Arguments == "--open", "Start Menu link does not open the native launcher");
                }
            });
            Require(Setup.HasPayload(current), "Cannot launch installed payload");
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
