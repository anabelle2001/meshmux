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
