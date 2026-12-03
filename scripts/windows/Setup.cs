using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Net;
using System.Threading;
using System.Web.Script.Serialization;
using System.Windows.Forms;

internal static class Setup
{
    const string BrowserUrl = "http://127.0.0.1:38761";
    const string IncompletePackage = "安装文件不完整。请先将 ZIP 中的全部文件解压到同一个文件夹，再打开 LANLink-Setup.exe。";
    static readonly string[] PayloadFiles = {
        "lanlink-agent.exe", "Install.ps1", "Launch.ps1", "Uninstall.ps1", "lanlink.ico", "LICENSE",
        "LANLink-Setup.exe", "web-files.json"
    };

    [STAThread]
    public static int Main(string[] args)
    {
        string local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        string install = Path.Combine(local, "Programs", "LANLink");
        string data = Path.Combine(local, "LANLink", "LANLink", "data");
        string current = Path.Combine(install, "current");
        string previous = Path.Combine(install, ".previous");
        try
        {
            bool fromShortcut = args.Length == 1 && args[0] == "--open";
            if (args.Length > 0 && !fromShortcut) throw new ArgumentException("无法识别启动参数。");
            if (!fromShortcut)
            {
                bool existing = HasPayload(current) || HasPayload(install) || Directory.Exists(previous);
                string message = existing
                    ? "这台电脑已经安装 LANLink。现在打开吗？可在设置中检查更新。"
                    : "要为当前用户安装并打开 LANLink 吗？安装后可从开始菜单打开。";
                if (MessageBox.Show(message, "LANLink", MessageBoxButtons.OKCancel,
                        MessageBoxIcon.Question) != DialogResult.OK) return 0;
            }

            Directory.CreateDirectory(data);
            using (FileStream update = new FileStream(Path.Combine(data, "update.lock"),
                    FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.ReadWrite))
            {
                try { update.Lock(0, 1); }
                catch (IOException ex) { throw new IOException("LANLink 正在启动、安装或更新，请稍后重试。", ex); }
                if (Directory.Exists(previous) && !IsRunning(Path.Combine(current, "lanlink-agent.exe")))
                    RestorePrevious(install);
                if (!Directory.Exists(current) && HasPayload(install)) current = install;
                if (!HasPayload(current))
                {
                    if (fromShortcut || Directory.Exists(install))
                        throw new IOException("安装文件不完整。请先卸载程序，再解压完整的 LANLink 安装包重新安装。");
                    InstallFresh(AppDomain.CurrentDomain.BaseDirectory, install, CreateShortcut);
                }
                else if (!fromShortcut && File.Exists(Path.Combine(install, "LANLink.exe")))
                    CreateShortcut(Path.Combine(install, "LANLink.exe"));
            }
            string nextLauncher = UpdatedLauncher(install, current, Application.ExecutablePath);
            if (nextLauncher == null)
                Open(current, data);
            else
                Process.Start(new ProcessStartInfo(nextLauncher, "--open") {
                    WorkingDirectory = current, UseShellExecute = false
                }).Dispose();
            return 0;
        }
        catch (Exception ex)
        {
            MessageBox.Show(ex.Message, "LANLink", MessageBoxButtons.OK, MessageBoxIcon.Error);
            return 1;
        }
    }

    internal static bool HasPayload(string directory)
    {
        return File.Exists(Path.Combine(directory, "lanlink-agent.exe")) &&
            File.Exists(Path.Combine(directory, "web", "index.html"));
    }

    internal static string UpdatedLauncher(string install, string current, string running)
    {
        // The stable shortcut also serves versions whose ZIP predates the graphical installer.
        string next = Path.Combine(current, "LANLink-Setup.exe");
        return string.Equals(running, Path.Combine(install, "LANLink.exe"), StringComparison.OrdinalIgnoreCase)
            && File.Exists(next) ? next : null;
    }

    internal static void InstallFresh(string source, string install, Action<string> createShortcut)
    {
        if (Directory.Exists(install))
            throw new IOException("这台电脑已有 LANLink，请在设置中检查更新。");
        if (!HasPayload(source)) throw new FileNotFoundException(IncompletePackage);
        foreach (string file in PayloadFiles)
            if (!File.Exists(Path.Combine(source, file))) throw new FileNotFoundException(IncompletePackage);

        string stage = Path.Combine(Path.GetDirectoryName(install), ".lanlink-install-" + Guid.NewGuid().ToString("N"));
        string payload = Path.Combine(stage, "current");
        Directory.CreateDirectory(payload);
        try
        {
            foreach (string file in PayloadFiles)
                File.Copy(Path.Combine(source, file), Path.Combine(payload, file));
            Dictionary<string, long> manifest;
            try
            {
                manifest = new JavaScriptSerializer().Deserialize<Dictionary<string, long>>(
                    File.ReadAllText(Path.Combine(payload, "web-files.json")));
            }
            catch (ArgumentException ex) { throw new IOException(IncompletePackage, ex); }
            catch (InvalidOperationException ex) { throw new IOException(IncompletePackage, ex); }
            if (manifest == null || !manifest.ContainsKey("index.html")) throw new IOException(IncompletePackage);
            CopyWeb(new DirectoryInfo(Path.Combine(source, "web")), Path.Combine(payload, "web"), "", manifest);
            if (manifest.Count != 0) throw new IOException(IncompletePackage);
            // The update helper replaces "current". The Start Menu always targets the stable launcher.
            File.Copy(Path.Combine(payload, "LANLink-Setup.exe"), Path.Combine(stage, "LANLink.exe"));
            foreach (string file in new[] { "Launch.ps1", "Uninstall.ps1", "lanlink.ico" })
                File.Copy(Path.Combine(payload, file), Path.Combine(stage, file));
            Directory.Move(stage, install);
            try { createShortcut(Path.Combine(install, "LANLink.exe")); }
            catch
            {
                Directory.Move(install, stage);
                throw;
            }
        }
        finally
        {
            if (Directory.Exists(stage)) Directory.Delete(stage, true);
        }
    }

    static void CopyWeb(DirectoryInfo source, string destination, string prefix, Dictionary<string, long> manifest)
    {
        if ((source.Attributes & FileAttributes.ReparsePoint) != 0)
            throw new IOException("网页文件夹包含不受支持的链接。请重新解压安装包。");
        Directory.CreateDirectory(destination);
        foreach (FileInfo file in source.GetFiles())
        {
            string key = prefix + file.Name;
            long size;
            if (!manifest.TryGetValue(key, out size)) continue;
            if ((file.Attributes & FileAttributes.ReparsePoint) != 0)
                throw new IOException("网页文件包含不受支持的链接。请重新解压安装包。");
            if (file.CopyTo(Path.Combine(destination, file.Name)).Length != size)
                throw new IOException(IncompletePackage);
            manifest.Remove(key);
        }
        foreach (DirectoryInfo subdir in source.GetDirectories())
            CopyWeb(subdir, Path.Combine(destination, subdir.Name), prefix + subdir.Name + "/", manifest);
    }

    static void CreateShortcut(string launcher)
    {
        string menu = Environment.GetFolderPath(Environment.SpecialFolder.Programs);
        SaveShortcut(launcher, Path.Combine(menu, "LANLink.lnk"));
    }

    internal static void SaveShortcut(string launcher, string shortcut)
    {
        dynamic shell = Activator.CreateInstance(Type.GetTypeFromProgID("WScript.Shell", true));
        dynamic link = shell.CreateShortcut(shortcut);
        link.TargetPath = launcher;
        link.Arguments = "--open";
        link.WorkingDirectory = Path.GetDirectoryName(launcher);
        link.IconLocation = launcher + ",0";
        link.Save();
    }

    // Same recovery contract as Launch.ps1. The caller holds update.lock.
    internal static void RestorePrevious(string install)
    {
        string previous = Path.Combine(install, ".previous");
        if (!Directory.Exists(previous) || File.Exists(Path.Combine(previous, ".committed"))) return;
        if (!HasPayload(previous)) throw new IOException("无法恢复先前版本。请使用完整安装包重新安装。");
        string current = Path.Combine(install, "current");
        string rejected = Path.Combine(install, ".rejected-" + Guid.NewGuid().ToString("N"));
        if (Directory.Exists(current)) Directory.Move(current, rejected);
        try { Directory.Move(previous, current); }
        catch
        {
            if (Directory.Exists(rejected)) Directory.Move(rejected, current);
            throw;
        }
        if (Directory.Exists(rejected))
        {
            try { Directory.Delete(rejected, true); }
            catch (IOException) { /* The restored application can start while old files are in use. */ }
            catch (UnauthorizedAccessException) { /* Uninstall also removes retired payloads. */ }
        }
    }

    static bool IsRunning(string binary)
    {
        foreach (Process candidate in Process.GetProcessesByName("lanlink-agent"))
            using (candidate)
            {
                try
                {
                    if (string.Equals(candidate.MainModule.FileName, binary, StringComparison.OrdinalIgnoreCase))
                        return true;
                }
                catch (InvalidOperationException) { /* Process already exited. */ }
                catch (Win32Exception) { /* Process belongs to another user. */ }
            }
        return false;
    }

    static void Open(string current, string data)
    {
        string binary = Path.Combine(current, "lanlink-agent.exe");
        using (Process started = IsRunning(binary) ? null :
            Process.Start(new ProcessStartInfo(binary,
                "--web-dir \"" + Path.Combine(current, "web") + "\"") {
                WorkingDirectory = current, UseShellExecute = false, CreateNoWindow = true
            }))
        {
            WaitForAgent(started, binary, BrowserUrl, data);
        }
        Process.Start(new ProcessStartInfo(BrowserUrl) { UseShellExecute = true });
    }

    internal static void WaitForAgent(Process started, string binary, string browserUrl, string data)
    {
        Stopwatch wait = Stopwatch.StartNew();
        while (wait.Elapsed < TimeSpan.FromSeconds(12))
        {
            if (started != null && started.HasExited && !IsRunning(binary))
                throw StartupFailure("LANLink 启动后已退出（退出码 " + started.ExitCode + "）。", browserUrl, data);
            var request = (HttpWebRequest)WebRequest.Create(browserUrl + "/api/v1/health");
            request.Proxy = null;
            request.Timeout = request.ReadWriteTimeout = 500;
            request.AllowAutoRedirect = false;
            try
            {
                using (var response = request.GetResponse())
                using (var reader = new StreamReader(response.GetResponseStream()))
                {
                    var buffer = new char[4097];
                    int count = reader.ReadBlock(buffer, 0, buffer.Length);
                    var health = count == buffer.Length ? null :
                        new JavaScriptSerializer().Deserialize<Health>(new string(buffer, 0, count));
                    if (health != null && health.service == "lanlink" && health.status == "ok" && IsRunning(binary))
                        return;
                }
            }
            catch (WebException) { /* Starting or another application owns the port. */ }
            catch (ArgumentException) { /* The response is not a health record. */ }
            catch (InvalidOperationException) { /* The response is not a health record. */ }
            Thread.Sleep(250);
        }
        throw StartupFailure("等待 LANLink 启动超时。", browserUrl, data);
    }

    static IOException StartupFailure(string reason, string browserUrl, string data)
    {
        string message = reason + "请检查本机端口 " + new Uri(browserUrl).Port + " 是否被占用。";
        string logs = Path.Combine(data, "logs");
        try
        {
            if (Directory.Exists(logs) && Directory.GetFiles(logs).Length > 0)
                message += "可在此查看日志：" + logs;
        }
        catch (IOException) { /* Logs may have moved since the failure. */ }
        catch (UnauthorizedAccessException) { /* Only point to readable logs. */ }
        return new IOException(message);
    }

    public sealed class Health { public string service { get; set; } public string status { get; set; } }
}
