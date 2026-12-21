using System;
using System.Drawing;
using System.Linq;
using System.Reflection;
using System.Windows.Forms;
using Meshmux.Client;

namespace Meshmux.App;

/// <summary>
/// Windows 11 system tray icon and quick menu.
/// </summary>
internal sealed class TrayHost : IDisposable
{
    private readonly NotifyIcon _icon;
    private readonly ContextMenuStrip _menu;
    private readonly Action _onShow;
    private readonly Action<bool> _onToggleEnabled;
    private readonly Action _onQuit;

    private readonly Icon _iconOn;
    private readonly Icon _iconOff;
    private readonly Icon _iconWarn;

    private bool _disposed;

    public TrayHost(Action onShow, Action<bool> onToggleEnabled, Action onQuit)
    {
        _onShow = onShow;
        _onToggleEnabled = onToggleEnabled;
        _onQuit = onQuit;

        _iconOn = LoadIcon("Meshmux.App.Assets.tray_on.ico");
        _iconOff = LoadIcon("Meshmux.App.Assets.tray_off.ico");
        _iconWarn = LoadIcon("Meshmux.App.Assets.tray_warn.ico");

        _menu = new ContextMenuStrip();
        _icon = new NotifyIcon
        {
            Icon = _iconOff,
            Text = "meshmux — Connecting to service...",
            ContextMenuStrip = _menu,
            Visible = true,
        };
        _icon.MouseClick += (_, args) =>
        {
            if (args.Button == MouseButtons.Left)
                _onShow();
        };
        _icon.DoubleClick += (_, _) => _onShow();

        RebuildMenu(null);
    }

    public void UpdateStatus(DaemonStatus? status)
    {
        if (_disposed) return;

        if (status is null)
        {
            _icon.Icon = _iconOff;
            _icon.Text = "meshmux — Service stopped";
        }
        else if (!status.Enabled)
        {
            _icon.Icon = _iconOff;
            _icon.Text = "meshmux — Off";
        }
        else
        {
            int connected = status.Profiles.Count(p => p.State == "connected");
            bool needsAttention = status.Problems.Count > 0
                || status.Conflicts.Count > 0
                || status.Profiles.Any(p => p.Mode != "off" && p.State is "needs_login" or "needs_approval" or "error");

            _icon.Icon = needsAttention ? _iconWarn : connected > 0 ? _iconOn : _iconOff;
            string summary = connected > 0
                ? $"meshmux — {connected} {(connected == 1 ? "network" : "networks")} connected"
                : needsAttention
                    ? "meshmux — Attention needed"
                    : "meshmux — On (no active networks)";
            // NotifyIcon.Text limit is 63 chars on older APIs, 127 on newer; keep concise.
            _icon.Text = summary.Length > 63 ? summary[..63] : summary;
        }

        RebuildMenu(status);
    }

    private void RebuildMenu(DaemonStatus? status)
    {
        _menu.Items.Clear();

        var openItem = new ToolStripMenuItem("Open meshmux") { Font = new Font(_menu.Font, FontStyle.Bold) };
        openItem.Click += (_, _) => _onShow();
        _menu.Items.Add(openItem);

        if (status is not null)
        {
            var toggle = new ToolStripMenuItem(status.Enabled ? "Turn meshmux Off" : "Turn meshmux On");
            bool nextState = !status.Enabled;
            toggle.Click += (_, _) => _onToggleEnabled(nextState);
            _menu.Items.Add(toggle);

            if (status.Profiles.Count > 0)
            {
                _menu.Items.Add(new ToolStripSeparator());
                foreach (var p in status.Profiles)
                {
                    string stateLabel = p.State switch
                    {
                        "connected" => "Connected",
                        "needs_login" => "Sign-in needed",
                        "needs_approval" => "Approval needed",
                        "starting" => "Connecting...",
                        "error" => "Error",
                        _ => "Off",
                    };
                    string dot = p.State switch
                    {
                        "connected" => "● ",
                        "needs_login" or "needs_approval" or "starting" => "◐ ",
                        "error" => "✕ ",
                        _ => "○ ",
                    };
                    var item = new ToolStripMenuItem($"{dot}{p.Name}  ({stateLabel})")
                    {
                        Enabled = true,
                    };
                    item.Click += (_, _) => _onShow();
                    _menu.Items.Add(item);
                }
            }
        }
        else
        {
            var statusItem = new ToolStripMenuItem("Service not running") { Enabled = false };
            _menu.Items.Add(statusItem);
        }

        _menu.Items.Add(new ToolStripSeparator());
        var quit = new ToolStripMenuItem("Quit");
        quit.Click += (_, _) => _onQuit();
        _menu.Items.Add(quit);
    }

    private static Icon LoadIcon(string resourceName)
    {
        using var stream = Assembly.GetExecutingAssembly().GetManifestResourceStream(resourceName);
        if (stream is not null)
            return new Icon(stream);
        return SystemIcons.Application;
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        _icon.Visible = false;
        _icon.Dispose();
        _menu.Dispose();
        _iconOn.Dispose();
        _iconOff.Dispose();
        _iconWarn.Dispose();
    }
}
