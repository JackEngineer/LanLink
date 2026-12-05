using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Net;
using System.Runtime.InteropServices;
using System.Runtime.InteropServices.ComTypes;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using System.Windows.Forms;

internal static class Setup
{
    const string BrowserUrl = "http://127.0.0.1:38761";
    internal const string DesktopShell = "lanlink-desktop-shell.exe";
    const string IncompletePackage = "安装文件不完整。请先将 ZIP 中的全部文件解压到同一个文件夹，再打开 LANLink-Setup.exe。";
    static readonly string[] PayloadFiles = {
        "lanlink-agent.exe", "Install.ps1", "Launch.ps1", "Uninstall.ps1", "lanlink.ico", "LICENSE",
        "LANLink-Setup.exe", "web-files.json", DesktopShell
    };

    [STAThread]
    public static int Main(string[] args)
    {
        string local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        string install = Path.Combine(local, "Programs", "LANLink");
        string data = Path.Combine(local, "LANLink", "LANLink", "data");
        string current = Path.Combine(install, "current");
        string previous = Path.Combine(install, ".previous");
        string resumeAfterFailure = null;
        try
        {
            bool fromShortcut = args.Length == 1 && args[0] == "--open";
            bool scripted = args.Length == 1 && args[0] == "--install";
            if (args.Length > 0 && !fromShortcut && !scripted) throw new ArgumentException("无法识别启动参数。");
            string source = AppDomain.CurrentDomain.BaseDirectory;
            bool external = !string.Equals(Application.ExecutablePath, Path.Combine(current, "LANLink-Setup.exe"), StringComparison.OrdinalIgnoreCase)
                && !string.Equals(Application.ExecutablePath, Path.Combine(install, "LANLink.exe"), StringComparison.OrdinalIgnoreCase);
            bool upgrade = external && scripted;
            if (!fromShortcut && !scripted)
            {
                bool existing = HasPayload(current) || HasPayload(install) || Directory.Exists(previous);
                upgrade = external && existing && !File.Exists(Path.Combine(current, DesktopShell));
                string message = upgrade
                    ? "要升级 LANLink 并打开独立窗口吗？升级时会短暂中断传输，聊天记录和已接收的文件会保留。"
                    : existing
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
                    InstallFresh(source, install, CreateShortcut);
                    current = Path.Combine(install, "current");
                }
                else if (upgrade && (scripted || !File.Exists(Path.Combine(current, DesktopShell))))
                {
                    UpgradeInstalled(source, install, CreateShortcut,
                        candidate => Open(install, candidate, data, true), out resumeAfterFailure);
                    return 0;
                }
                else if (!fromShortcut && File.Exists(Path.Combine(install, "LANLink.exe")))
                    CreateShortcut(Path.Combine(install, "LANLink.exe"));
            }
            string nextLauncher = UpdatedLauncher(install, current, Application.ExecutablePath);
            if (nextLauncher == null)
                Open(install, current, data);
            else
                Process.Start(new ProcessStartInfo(nextLauncher, "--open") {
                    WorkingDirectory = current, UseShellExecute = false
                }).Dispose();
            return 0;
        }
        catch (Exception ex)
        {
            if (resumeAfterFailure != null)
            {
                try
                {
                    if (!IsRunning(Path.Combine(resumeAfterFailure, "lanlink-agent.exe")))
                        StartAgent(resumeAfterFailure).Dispose();
                }
                catch (Win32Exception) { /* The previous version can still be reopened from the Start Menu. */ }
            }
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

    internal static void UpgradeInstalled(string source, string install, Action<string> createShortcut,
        Action<string> verifyCandidate, out string resumeAfterFailure)
    {
        string stage = Path.Combine(Path.GetDirectoryName(install), ".lanlink-upgrade-" + Guid.NewGuid().ToString("N"));
        string current = Path.Combine(install, "current");
        string previous = Path.Combine(install, ".previous");
        string oldDirectory = HasPayload(current) ? current : install;
        string oldAgent = Path.Combine(oldDirectory, "lanlink-agent.exe");
        resumeAfterFailure = null;
        bool backedUp = false, published = false;
        var changedFiles = new List<string>();
        try
        {
            // Validate and stage the complete ZIP before interrupting any running Agent.
            InstallFresh(source, stage, delegate {});
            if (Directory.Exists(previous))
            {
                if (!File.Exists(Path.Combine(previous, ".committed")))
                    throw new IOException("上次升级尚未完成。请重新打开 LANLink 后再试。");
                Directory.Move(previous, Path.Combine(stage, "retired"));
            }
            if (IsRunning(oldAgent))
            {
                resumeAfterFailure = oldDirectory;
                StopAgent(oldAgent);
            }
            if (Directory.Exists(current))
            {
                Directory.Move(current, previous);
                backedUp = true;
            }
            Directory.Move(Path.Combine(stage, "current"), current);
            published = true;
            foreach (string file in new[] { "Launch.ps1", "Uninstall.ps1", "lanlink.ico", "LANLink.exe" })
            {
                string stable = Path.Combine(install, file);
                if (File.Exists(stable))
                    File.Replace(Path.Combine(stage, file), stable, Path.Combine(stage, file + ".old"));
                else
                    File.Move(Path.Combine(stage, file), stable);
                changedFiles.Add(file);
            }
            verifyCandidate(current);
            if (backedUp) File.WriteAllText(Path.Combine(previous, ".committed"), "");
            createShortcut(Path.Combine(install, "LANLink.exe"));
            resumeAfterFailure = null;
        }
        catch
        {
            if (published) StopAgent(Path.Combine(current, "lanlink-agent.exe"));
            foreach (string file in changedFiles)
            {
                string backup = Path.Combine(stage, file + ".old");
                string stable = Path.Combine(install, file);
                if (File.Exists(backup)) File.Replace(backup, stable, null);
                else File.Delete(stable);
            }
            if (published) Directory.Move(current, Path.Combine(stage, "failed"));
            if (backedUp)
            {
                File.Delete(Path.Combine(previous, ".committed"));
                Directory.Move(previous, current);
            }
            throw;
        }
        finally
        {
            if (Directory.Exists(stage)) TryDeleteDirectory(stage);
        }
        if (backedUp) TryDeleteDirectory(previous);
    }

    static void TryDeleteDirectory(string directory)
    {
        try { Directory.Delete(directory, true); }
        catch (IOException) { /* A later install or uninstall can remove retired files. */ }
        catch (UnauthorizedAccessException) {}
    }

    static void CreateShortcut(string launcher)
    {
        string menu = Environment.GetFolderPath(Environment.SpecialFolder.Programs);
        SaveShortcut(launcher, Path.Combine(menu, "LANLink.lnk"));
    }

    // IShellLinkW uses Unicode paths and takes the icon path and index separately.
    // Vtable order follows shobjidl_core.h, including methods not used below.
    [ComImport, Guid("000214F9-0000-0000-C000-000000000046"),
        InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    internal interface IShellLinkW
    {
        void GetPath([Out, MarshalAs(UnmanagedType.LPWStr)] StringBuilder path, int capacity, IntPtr findData, uint flags);
        void GetIDList(out IntPtr idList);
        void SetIDList(IntPtr idList);
        void GetDescription([Out, MarshalAs(UnmanagedType.LPWStr)] StringBuilder text, int capacity);
        void SetDescription([MarshalAs(UnmanagedType.LPWStr)] string text);
        void GetWorkingDirectory([Out, MarshalAs(UnmanagedType.LPWStr)] StringBuilder path, int capacity);
        void SetWorkingDirectory([MarshalAs(UnmanagedType.LPWStr)] string path);
        void GetArguments([Out, MarshalAs(UnmanagedType.LPWStr)] StringBuilder args, int capacity);
        void SetArguments([MarshalAs(UnmanagedType.LPWStr)] string args);
        void GetHotkey(out ushort key);
        void SetHotkey(ushort key);
        void GetShowCmd(out int show);
        void SetShowCmd(int show);
        void GetIconLocation([Out, MarshalAs(UnmanagedType.LPWStr)] StringBuilder path, int capacity, out int index);
        void SetIconLocation([MarshalAs(UnmanagedType.LPWStr)] string path, int index);
        void SetRelativePath([MarshalAs(UnmanagedType.LPWStr)] string path, uint reserved);
        void Resolve(IntPtr hwnd, uint flags);
        void SetPath([MarshalAs(UnmanagedType.LPWStr)] string path);
    }

    internal static IShellLinkW NewShellLink()
    {
        return (IShellLinkW)Activator.CreateInstance(
            Type.GetTypeFromCLSID(new Guid("00021401-0000-0000-C000-000000000046"), true));
    }

    internal static void SaveShortcut(string launcher, string shortcut)
    {
        string staged = Path.Combine(Path.GetDirectoryName(shortcut), ".lanlink-" + Guid.NewGuid().ToString("N") + ".lnk");
        var link = NewShellLink();
        try
        {
            link.SetPath(launcher);
            link.SetArguments("--open");
            link.SetWorkingDirectory(Path.GetDirectoryName(launcher));
            link.SetIconLocation(launcher, 0);
            ((IPersistFile)link).Save(staged, true);
            if (File.Exists(shortcut)) File.Replace(staged, shortcut, null);
            else File.Move(staged, shortcut);
        }
        finally
        {
            Marshal.FinalReleaseComObject(link);
            File.Delete(staged);
        }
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

    static bool MatchesBinary(Process process, string binary)
    {
        try { return string.Equals(process.MainModule.FileName, binary, StringComparison.OrdinalIgnoreCase); }
        catch (InvalidOperationException) { return false; }
        catch (Win32Exception) { return false; }
    }

    static bool IsRunning(string binary)
    {
        foreach (Process candidate in Process.GetProcessesByName(Path.GetFileNameWithoutExtension(binary)))
            using (candidate) { if (MatchesBinary(candidate, binary)) return true; }
        return false;
    }

    static void StopAgent(string binary)
    {
        foreach (Process process in Process.GetProcessesByName("lanlink-agent"))
            using (process)
            {
                if (!MatchesBinary(process, binary)) continue;
                try { process.Kill(); }
                catch (InvalidOperationException) { continue; }
                if (!process.WaitForExit(10000)) throw new IOException("LANLink 尚未退出，请稍后再试。");
            }
    }

    static Process StartAgent(string current, bool duringUpgrade = false)
    {
        string binary = Path.Combine(current, "lanlink-agent.exe");
        var start = new ProcessStartInfo(binary,
            "--web-dir \"" + Path.Combine(current, "web") + "\"") {
            WorkingDirectory = current, UseShellExecute = false, CreateNoWindow = true
        };
        // Same child-process contract as the Agent's updater, which also owns update.lock.
        if (duringUpgrade) start.EnvironmentVariables["LANLINK_UPGRADE_START"] = "1";
        return Process.Start(start);
    }

    static void Open(string install, string current, string data, bool duringUpgrade = false)
    {
        string binary = Path.Combine(current, "lanlink-agent.exe");
        string desktop = CacheDesktopShell(current, install);
        using (Process started = IsRunning(binary) ? null : StartAgent(current, duringUpgrade))
        {
            WaitForAgent(started, binary, BrowserUrl, data);
        }
        CloseRetiredWindows(install, desktop);
        using (Process window = Process.Start(new ProcessStartInfo(desktop) {
            WorkingDirectory = Path.GetDirectoryName(desktop), UseShellExecute = false
        }))
        {
            if (!duringUpgrade) return;
            Stopwatch wait = Stopwatch.StartNew();
            while (wait.Elapsed < TimeSpan.FromSeconds(15))
            {
                uint owner;
                IntPtr hwnd = FindWindow("LANLink.Desktop.Workbench", null);
                if (hwnd != IntPtr.Zero && IsWindowVisible(hwnd) && GetWindowThreadProcessId(hwnd, out owner) != 0)
                {
                    try
                    {
                        using (var process = Process.GetProcessById((int)owner))
                            if (MatchesBinary(process, desktop)) return;
                    }
                    catch (ArgumentException) { /* The window just closed. */ }
                }
                if (window.HasExited && window.ExitCode != 0) break;
                Thread.Sleep(100);
            }
            if (!window.HasExited) window.Kill();
            throw new IOException("无法打开新版 LANLink 窗口。请检查 Microsoft Edge WebView2 运行时后重试。");
        }
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr FindWindow(string className, string title);

    [DllImport("user32.dll")]
    static extern uint GetWindowThreadProcessId(IntPtr window, out uint processId);

    [DllImport("user32.dll")]
    static extern bool IsWindowVisible(IntPtr window);

    static string Sha256(Stream file)
    {
        using (var sha = SHA256.Create())
            return BitConverter.ToString(sha.ComputeHash(file)).Replace("-", "").ToLowerInvariant();
    }

    internal static string CacheDesktopShell(string current, string install)
    {
        string source = Path.Combine(current, DesktopShell);
        if (!File.Exists(source))
            throw new FileNotFoundException("找不到 LANLink 窗口。请完整解压新版安装包，双击 LANLink-Setup.exe 重新安装。");
        using (var input = File.OpenRead(source))
        {
            string hash = Sha256(input);
            string directory = Path.Combine(install, ".desktop", hash);
            Directory.CreateDirectory(directory);
            string cached = Path.Combine(directory, DesktopShell);
            if (File.Exists(cached))
                using (var existing = File.OpenRead(cached)) { if (Sha256(existing) == hash) return cached; }
            string temp = Path.Combine(directory, Guid.NewGuid().ToString("N") + ".tmp");
            try
            {
                input.Position = 0;
                using (var output = new FileStream(temp, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                    input.CopyTo(output);
                if (File.Exists(cached)) File.Replace(temp, cached, null);
                else
                {
                    try { File.Move(temp, cached); }
                    catch (IOException) { if (!File.Exists(cached)) throw; }
                }
                using (var published = File.OpenRead(cached))
                    if (Sha256(published) != hash) throw new IOException("无法验证 LANLink 窗口文件。请重新打开 LANLink。");
                return cached;
            }
            finally { File.Delete(temp); }
        }
    }

    static void CloseRetiredWindows(string install, string desktop)
    {
        foreach (string directory in Directory.GetDirectories(Path.Combine(install, ".desktop")))
        {
            string name = Path.GetFileName(directory);
            string retired = Path.Combine(directory, DesktopShell);
            if (!System.Text.RegularExpressions.Regex.IsMatch(name, "^[0-9a-f]{64}$") ||
                (File.GetAttributes(directory) & FileAttributes.ReparsePoint) != 0 ||
                string.Equals(retired, desktop, StringComparison.OrdinalIgnoreCase)) continue;
            foreach (Process window in Process.GetProcessesByName("lanlink-desktop-shell"))
                using (window)
                {
                    if (!MatchesBinary(window, retired)) continue;
                    if (!window.HasExited && (!window.CloseMainWindow() || !window.WaitForExit(5000)) && !window.HasExited)
                        throw new IOException("请关闭旧的 LANLink 窗口，再重新打开 LANLink。");
                }
            try { File.Delete(retired); Directory.Delete(directory); }
            catch (IOException) { /* WebView2 may still be releasing files from the old window. */ }
            catch (UnauthorizedAccessException) {}
        }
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
