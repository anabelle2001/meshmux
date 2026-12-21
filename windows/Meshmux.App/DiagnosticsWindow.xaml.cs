using System;
using System.Text.Json;
using System.Windows;
using Meshmux.Client;

namespace Meshmux.App;

public partial class DiagnosticsWindow : Window
{
    private static readonly JsonSerializerOptions Pretty = new(ProtocolJson.Options) { WriteIndented = true };

    public DiagnosticsWindow(DaemonStatus? status, string? lastError)
    {
        InitializeComponent();
        string pipe = Environment.GetEnvironmentVariable("MESHMUX_SOCKET") ?? @"\\.\pipe\meshmux";
        InfoText.Text = $"Control pipe: {pipe} · Service log (admin-only): C:\\ProgramData\\meshmux\\meshmux.log";

        if (status is not null)
        {
            JsonBox.Text = JsonSerializer.Serialize(status, Pretty);
        }
        else
        {
            JsonBox.Text = $"Service unavailable.\n\nLast error: {lastError ?? "none"}";
        }
    }

    private void Copy_Click(object sender, RoutedEventArgs e)
    {
        try
        {
            Clipboard.SetText(JsonBox.Text);
        }
        catch
        {
        }
    }

    private async void Restart_Click(object sender, RoutedEventArgs e)
    {
        RestartBtn.IsEnabled = false;
        RestartBtn.Content = "Restarting...";
        bool ok = await ServiceHelper.RestartServiceElevatedAsync();
        RestartBtn.Content = ok ? "Restarted" : "Restart service (Admin)";
        RestartBtn.IsEnabled = true;
    }

    private void Close_Click(object sender, RoutedEventArgs e) => Close();
}
