using System;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using Meshmux.Client;

namespace Meshmux.App;

public partial class App : System.Windows.Application
{
    private const string MutexName = @"Local\meshmux-ui-single-instance";
    private const string ShowEventName = @"Local\meshmux-ui-show-window";

    private Mutex? _instanceMutex;
    private EventWaitHandle? _showEvent;
    private CancellationTokenSource? _watchCts;
    private MainWindow? _mainWindow;
    private TrayHost? _tray;

    protected override void OnStartup(StartupEventArgs e)
    {
        base.OnStartup(e);

        bool createdNew;
        _instanceMutex = new Mutex(initiallyOwned: true, MutexName, out createdNew);
        if (!createdNew)
        {
            // Signal the running instance to show its window and exit.
            try
            {
                using var ev = EventWaitHandle.OpenExisting(ShowEventName);
                ev.Set();
            }
            catch
            {
                // Ignore if the other instance is shutting down.
            }
            Shutdown();
            return;
        }

        _showEvent = new EventWaitHandle(false, EventResetMode.AutoReset, ShowEventName);
        _watchCts = new CancellationTokenSource();
        StartShowWatcher(_watchCts.Token);

        var client = new PipeClient();
        _mainWindow = new MainWindow(client);
        _tray = new TrayHost(
            onShow: ShowMainWindow,
            onToggleEnabled: enabled => _mainWindow.ToggleEnabledFromTray(enabled),
            onQuit: QuitApp);

        _mainWindow.StatusUpdated += status => _tray.UpdateStatus(status);
        _mainWindow.ServiceUnavailable += () => _tray.UpdateStatus(null);
        _mainWindow.QuitRequested += QuitApp;

        bool startInTray = e.Args.Any(a =>
            string.Equals(a, "--tray", StringComparison.OrdinalIgnoreCase) ||
            string.Equals(a, "/tray", StringComparison.OrdinalIgnoreCase));

        if (!startInTray)
        {
            ShowMainWindow();
        }
        else
        {
            _mainWindow.StartBackgroundPolling();
        }
    }

    private void StartShowWatcher(CancellationToken ct)
    {
        _ = Task.Run(() =>
        {
            var handles = new WaitHandle[] { _showEvent!, ct.WaitHandle };
            while (!ct.IsCancellationRequested)
            {
                int idx = WaitHandle.WaitAny(handles);
                if (idx == 0)
                {
                    Dispatcher.BeginInvoke(ShowMainWindow);
                }
                else
                {
                    break;
                }
            }
        }, ct);
    }

    private void ShowMainWindow()
    {
        if (_mainWindow is null) return;
        if (!_mainWindow.IsVisible)
            _mainWindow.Show();
        if (_mainWindow.WindowState == WindowState.Minimized)
            _mainWindow.WindowState = WindowState.Normal;
        _mainWindow.Activate();
        _mainWindow.Topmost = true;
        _mainWindow.Topmost = false;
        _mainWindow.Focus();
    }

    private void QuitApp()
    {
        _watchCts?.Cancel();
        _tray?.Dispose();
        _tray = null;
        if (_mainWindow is not null)
        {
            _mainWindow.AllowClose = true;
            _mainWindow.Close();
        }
        _showEvent?.Dispose();
        _instanceMutex?.Dispose();
        Shutdown();
    }
}
