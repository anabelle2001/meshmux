using System;
using System.Collections.Generic;
using System.Linq;
using System.Windows;
using System.Windows.Controls;
using Meshmux.Client;

namespace Meshmux.App;

public partial class AddProfileWindow : Window
{
    private readonly IReadOnlyList<ProfileSnapshot> _existing;
    private bool _labelManuallyEdited;
    private bool _updatingLabel;

    public string ProfileName { get; private set; } = "";
    public string Kind { get; private set; } = "netbird";
    public string Label { get; private set; } = "";
    public string Hostname { get; private set; } = "";
    public string? ServerUrl { get; private set; }
    public string? AuthKeyValue { get; private set; }
    public string InitialMode { get; private set; } = "qualified";

    public AddProfileWindow(IReadOnlyList<ProfileSnapshot> existing)
    {
        InitializeComponent();
        _existing = existing;
        HostnameBox.Text = Environment.MachineName.ToLowerInvariant();
        RefreshLabels();
        NameBox.Focus();
    }

    private string SelectedKind => KindTailscale?.IsChecked == true ? "tailscale" : "netbird";

    private void Kind_Changed(object sender, RoutedEventArgs e)
    {
        if (!IsLoaded) return;
        RefreshLabels();
    }

    private void Auth_Changed(object sender, RoutedEventArgs e)
    {
        if (!IsLoaded) return;
        KeyPanel.Visibility = AuthKey.IsChecked == true ? Visibility.Visible : Visibility.Collapsed;
    }

    private void NameBox_TextChanged(object sender, TextChangedEventArgs e)
    {
        if (_labelManuallyEdited) return;
        _updatingLabel = true;
        LabelBox.Text = Labels.FromName(NameBox.Text);
        _updatingLabel = false;
        RefreshLabels();
    }

    private void LabelBox_TextChanged(object sender, TextChangedEventArgs e)
    {
        if (!_updatingLabel)
            _labelManuallyEdited = true;
        RefreshLabels();
    }

    private void RefreshLabels()
    {
        if (ServerUrlLabel is null || LabelPreview is null) return;
        bool isNetBird = SelectedKind == "netbird";
        ServerUrlLabel.Text = isNetBird ? "Management URL (optional)" : "Control URL (optional)";
        ServerUrlHint.Text = isNetBird
            ? "Leave blank to use NetBird's default management server."
            : "Leave blank for Tailscale, or enter your Headscale URL.";
        AuthKey.Content = isNetBird ? "Setup key" : "Auth key";
        KeyLabel.Text = isNetBird ? "Setup key" : "Auth key";
        KeyPanel.Visibility = AuthKey.IsChecked == true ? Visibility.Visible : Visibility.Collapsed;

        string lbl = LabelBox.Text.Trim();
        LabelPreview.Text = $"Qualified example: {Labels.QualifiedExample(SelectedKind, lbl)}";

        string? err = ValidateLabel(lbl);
        LabelError.Text = err ?? "";
        LabelError.Visibility = err is null ? Visibility.Collapsed : Visibility.Visible;
    }

    private string? ValidateLabel(string lbl)
    {
        if (string.IsNullOrEmpty(lbl))
            return null;
        if (!Labels.IsValid(lbl))
            return "Use lowercase letters, digits, and hyphens only (no leading/trailing hyphen).";
        string kind = SelectedKind;
        if (_existing.Any(p => p.Kind.Equals(kind, StringComparison.OrdinalIgnoreCase)
                               && p.Label.Equals(lbl, StringComparison.OrdinalIgnoreCase)))
        {
            return $"Another {(kind == "netbird" ? "NetBird" : "Tailscale")} profile already uses label \"{lbl}\".";
        }
        return null;
    }

    private void Cancel_Click(object sender, RoutedEventArgs e) => DialogResult = false;

    private void Save_Click(object sender, RoutedEventArgs e)
    {
        FormError.Visibility = Visibility.Collapsed;

        string name = NameBox.Text.Trim();
        string lbl = LabelBox.Text.Trim();
        if (string.IsNullOrEmpty(lbl) && !string.IsNullOrEmpty(name))
            lbl = Labels.FromName(name);
        if (string.IsNullOrEmpty(name))
            name = lbl;

        if (string.IsNullOrEmpty(lbl))
        {
            ShowError("Enter a name or DNS label for this network.");
            return;
        }
        string? labelErr = ValidateLabel(lbl);
        if (labelErr is not null)
        {
            ShowError(labelErr);
            return;
        }

        string? key = null;
        if (AuthKey.IsChecked == true)
        {
            key = KeyBox.Password.Trim();
            if (string.IsNullOrEmpty(key))
            {
                ShowError(SelectedKind == "netbird"
                    ? "Enter a NetBird setup key, or choose Browser (SSO)."
                    : "Enter a Tailscale auth key, or choose Browser (SSO).");
                return;
            }
        }

        string? serverUrl = string.IsNullOrWhiteSpace(ServerUrlBox.Text) ? null : ServerUrlBox.Text.Trim();
        if (serverUrl is not null && !Uri.TryCreate(serverUrl, UriKind.Absolute, out _))
        {
            ShowError("Server URL must be a valid URL (for example https://example.com).");
            return;
        }

        ProfileName = name;
        Kind = SelectedKind;
        Label = lbl;
        Hostname = string.IsNullOrWhiteSpace(HostnameBox.Text)
            ? Environment.MachineName.ToLowerInvariant()
            : HostnameBox.Text.Trim();
        ServerUrl = serverUrl;
        AuthKeyValue = key;
        InitialMode = (InitialModeBox.SelectedItem as ComboBoxItem)?.Tag as string ?? "qualified";
        DialogResult = true;
    }

    private void ShowError(string msg)
    {
        FormError.Text = msg;
        FormError.Visibility = Visibility.Visible;
    }
}
