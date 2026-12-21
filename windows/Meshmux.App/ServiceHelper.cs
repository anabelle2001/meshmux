using System;
using System.Diagnostics;
using System.IO;
using System.Threading.Tasks;

namespace Meshmux.App;

/// <summary>
/// Helpers for launching URLs and invoking elevated service commands on demand.
/// The UI itself always runs without administrator privileges.
/// </summary>
internal static class ServiceHelper
{
    public static string ServiceLogPath { get; } = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData),
        "meshmux",
        "meshmux.log");

    /// <summary>
    /// Reads the tail of <c>C:\ProgramData\meshmux\meshmux.log</c> without
    /// blocking the service's writes or log rotation. Returns <c>null</c> if
    /// the file does not exist or cannot be read by this user.
    /// </summary>
    public static string? TryReadRecentServiceLog(int maxBytes = 32 * 1024, int maxLines = 120)
    {
        try
        {
            if (!File.Exists(ServiceLogPath)) return null;
            using var fs = new FileStream(
                ServiceLogPath,
                FileMode.Open,
                FileAccess.Read,
                FileShare.ReadWrite | FileShare.Delete);
            long len = fs.Length;
            if (len == 0) return null;
            if (len > maxBytes)
                fs.Seek(-maxBytes, SeekOrigin.End);
            using var reader = new StreamReader(fs);
            string text = reader.ReadToEnd();
            if (len > maxBytes)
            {
                int nl = text.IndexOf('\n');
                if (nl >= 0 && nl + 1 < text.Length)
                    text = text[(nl + 1)..];
            }
            var lines = text.Replace("\r\n", "\n").Split('\n');
            if (lines.Length > maxLines)
                lines = lines[^maxLines..];
            return string.Join(Environment.NewLine, lines).Trim();
        }
        catch
        {
            return null;
        }
    }

    /// <summary>
    /// Pulls the most relevant crash or stop line from the latest service run
    /// in <paramref name="logTail"/> so the UI banner can explain why the
    /// background service went away.
    /// </summary>
    public static string? ExtractLastFailureSummary(string? logTail)
    {
        if (string.IsNullOrWhiteSpace(logTail)) return null;
        var lines = logTail.Replace("\r\n", "\n").Split('\n');

        // Focus on the most recent service start if visible in the tail.
        int startIdx = 0;
        for (int i = lines.Length - 1; i >= 0; i--)
        {
            if (lines[i].StartsWith("TUN ", StringComparison.Ordinal))
            {
                startIdx = i;
                break;
            }
        }

        for (int i = lines.Length - 1; i >= startIdx; i--)
        {
            string line = lines[i].Trim();
            if (line.StartsWith("panic:", StringComparison.OrdinalIgnoreCase)
                || line.StartsWith("fatal error:", StringComparison.OrdinalIgnoreCase)
                || line.StartsWith("stopped:", StringComparison.OrdinalIgnoreCase)
                || line.Contains("panicked at", StringComparison.OrdinalIgnoreCase))
            {
                return line;
            }
        }
        return null;
    }

    public static void OpenBrowser(string url)
    {
        if (string.IsNullOrWhiteSpace(url)) return;
        if (!Uri.TryCreate(url, UriKind.Absolute, out var uri) ||
            (uri.Scheme != Uri.UriSchemeHttp && uri.Scheme != Uri.UriSchemeHttps))
        {
            return;
        }
        Process.Start(new ProcessStartInfo
        {
            FileName = uri.AbsoluteUri,
            UseShellExecute = true,
        });
    }

    public static string FindServiceExe()
    {
        string besideUi = Path.Combine(AppContext.BaseDirectory, "meshmux.exe");
        if (File.Exists(besideUi)) return besideUi;
        string programFiles = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
            "meshmux",
            "meshmux.exe");
        if (File.Exists(programFiles)) return programFiles;
        return "meshmux.exe";
    }

    /// <summary>
    /// Prompts UAC once to install/start the meshmux Windows service.
    /// </summary>
    public static Task<bool> StartOrInstallServiceElevatedAsync()
    {
        return Task.Run(() =>
        {
            try
            {
                string exe = FindServiceExe();
                var psi = new ProcessStartInfo
                {
                    FileName = exe,
                    Arguments = "install",
                    UseShellExecute = true,
                    Verb = "runas",
                    WindowStyle = ProcessWindowStyle.Hidden,
                };
                using var proc = Process.Start(psi);
                if (proc is null) return false;
                proc.WaitForExit(30_000);
                return proc.ExitCode == 0;
            }
            catch
            {
                return false;
            }
        });
    }

    public static Task<bool> RestartServiceElevatedAsync()
    {
        return Task.Run(() =>
        {
            try
            {
                var psi = new ProcessStartInfo
                {
                    FileName = "cmd.exe",
                    Arguments = "/c net stop meshmux & net start meshmux",
                    UseShellExecute = true,
                    Verb = "runas",
                    WindowStyle = ProcessWindowStyle.Hidden,
                };
                using var proc = Process.Start(psi);
                if (proc is null) return false;
                proc.WaitForExit(30_000);
                return proc.ExitCode == 0;
            }
            catch
            {
                return false;
            }
        });
    }
}
