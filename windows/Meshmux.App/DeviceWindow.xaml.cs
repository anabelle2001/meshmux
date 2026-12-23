using System;
using System.Collections.Generic;
using System.Linq;
using System.Text;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using Meshmux.Client;

namespace Meshmux.App;

public partial class DeviceWindow : Window
{
    public bool OverrideChanged { get; private set; }
    public string? NewOverride { get; private set; }

    public bool ExitNodeChanged { get; private set; }
    public string? NewExitProfileId { get; private set; }
    public string? NewExitNodeId { get; private set; }

    private string? _offerProfileId;
    private string? _offerNodeId;
    private bool _offerCurrentlySelected;

    public DeviceWindow(DaemonStatus status, ProfileSnapshot profile, DeviceSnapshot device)
    {
        InitializeComponent();

        TitleText.Text = device.Name;
        StatusDot.Fill = device.Online switch
        {
            true => (Brush)FindResource("OnlineBrush"),
            false => (Brush)FindResource("OfflineBrush"),
            null => Brushes.Transparent,
        };
        if (device.Online is null)
        {
            StatusDot.Stroke = (Brush)FindResource("OfflineBrush");
            StatusDot.StrokeThickness = 1.5;
        }

        var parts = new List<string>
        {
            device.Online switch { true => "Online", false => "Offline", null => "Status unknown" },
            profile.Name,
        };
        if (!string.IsNullOrEmpty(device.LatencyText))
            parts.Add(device.LatencyText);
        if (device.Relayed is not null)
            parts.Add(device.Relayed.Value ? "Relayed" : "Direct");
        SubtitleText.Text = string.Join(" · ", parts);

        AddRow("DNS name", device.Dns);
        AddRow("IPv4 address", device.V4);
        AddRow("IPv6 address", device.V6);
        if (!device.Qualified)
        {
            AddRow("Qualified DNS", device.QualifiedName);
            AddRow("Qualified IPv6", device.QualifiedV6);
        }
        else
        {
            AddRow("Network IPv4", device.NetworkV4);
            AddRow("Network IPv6", device.NetworkV6);
        }

        var connLines = new List<string>();
        if (device.Connection is { } conn)
        {
            if (!string.IsNullOrWhiteSpace(conn.NatTraversal)) connLines.Add($"Path: {conn.NatTraversal}");
            if (!string.IsNullOrWhiteSpace(conn.Crypto)) connLines.Add($"Crypto: {conn.Crypto}");
            if (conn.PostQuantum is bool pq) connLines.Add($"Post-quantum PSK: {(pq ? "Enabled (Rosenpass)" : "Not enabled")}");
            if (!string.IsNullOrWhiteSpace(conn.LocalIceType) || !string.IsNullOrWhiteSpace(conn.RemoteIceType))
                connLines.Add($"ICE candidates: {conn.LocalIceType ?? "?"} ↔ {conn.RemoteIceType ?? "?"}");
            if (!string.IsNullOrWhiteSpace(conn.RemoteEndpoint)) connLines.Add($"Remote endpoint: {conn.RemoteEndpoint}");
            if (!string.IsNullOrWhiteSpace(conn.LocalEndpoint)) connLines.Add($"Local endpoint: {conn.LocalEndpoint}");
            if (!string.IsNullOrWhiteSpace(conn.Relay)) connLines.Add($"Relay: {conn.Relay}");
            if (conn.RxBytes is not null || conn.TxBytes is not null)
                connLines.Add($"Traffic: RX {conn.RxBytes ?? 0} B · TX {conn.TxBytes ?? 0} B");
        }
        else if (device.Relayed is bool relayed)
        {
            connLines.Add(relayed ? "Path: Relayed" : "Path: Direct WireGuard");
            connLines.Add("Crypto: WireGuard Noise_IKpsk2 (Curve25519, ChaCha20-Poly1305, BLAKE2s)");
        }
        else
        {
            connLines.Add("No active tunnel session with this peer yet.");
        }
        ConnectionDetailsText.Text = string.Join("\n", connLines);

        if (device.Collisions.Count > 0 && profile.Mode == "on")
        {
            var sb = new StringBuilder();
            foreach (var c in device.Collisions)
            {
                var otherProfile = status.ById(c.Profile);
                var otherDevice = otherProfile?.Devices.FirstOrDefault(x => x.Id == c.Peer);
                string otherLabel = $"{otherDevice?.Name ?? c.Peer} ({otherProfile?.Name ?? c.Profile})";
                string addrs = string.Join(", ", c.Addrs);
                sb.AppendLine(c.OtherWins
                    ? $"{addrs} currently reaches {otherLabel} instead of {device.Name}."
                    : $"{addrs} is shared with {otherLabel}; {device.Name} currently wins.");
            }
            sb.Append($"You can switch {device.Name} to its Qualified name ({device.QualifiedName}) so both devices stay reachable.");
            CollisionText.Text = sb.ToString();
            CollisionCard.Visibility = Visibility.Visible;
        }

        if (!string.IsNullOrEmpty(device.Override) && profile.Mode == "on")
        {
            OverrideText.Text = device.Override == "qualified"
                ? $"Override: reachable only via Qualified name ({device.QualifiedName})."
                : "Override: address collisions are ignored for this device.";
            OverrideCard.Visibility = Visibility.Visible;
        }

        if (status.CanUseExitNode)
        {
            var offer = profile.ExitNodes.FirstOrDefault(x => x.Peers.Contains(device.Id));
            if (offer is not null)
            {
                _offerProfileId = profile.Id;
                _offerNodeId = offer.Id;
                _offerCurrentlySelected = status.ExitNode is not null
                    && status.ExitNode.Profile == profile.Id
                    && status.ExitNode.Node == offer.Id;
                ExitNodeText.Text = _offerCurrentlySelected
                    ? "Internet traffic is currently routed through this exit node."
                    : "This device offers exit-node routing for internet traffic.";
                ExitNodeBtn.Content = _offerCurrentlySelected ? "Stop using exit node" : "Use as exit node";
                ExitNodeCard.Visibility = Visibility.Visible;
            }
        }
    }

    private void AddRow(string label, string? value)
    {
        if (string.IsNullOrWhiteSpace(value)) return;

        var grid = new Grid { Margin = new Thickness(0, 4, 0, 4) };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var stack = new StackPanel();
        stack.Children.Add(new TextBlock
        {
            Text = label,
            FontSize = 11.5,
            Opacity = 0.65,
        });
        stack.Children.Add(new TextBlock
        {
            Text = value,
            FontFamily = new FontFamily("Cascadia Mono, Consolas, Courier New"),
            FontSize = 13,
            TextTrimming = TextTrimming.CharacterEllipsis,
            ToolTip = value,
        });

        var copyBtn = new Button
        {
            Content = "Copy",
            Padding = new Thickness(10, 3, 10, 3),
            VerticalAlignment = VerticalAlignment.Center,
            FontSize = 12,
        };
        copyBtn.Click += (_, _) =>
        {
            try
            {
                Clipboard.SetText(value);
                CopiedHint.Text = $"Copied {value}";
                CopiedHint.Visibility = Visibility.Visible;
            }
            catch
            {
                // Clipboard can occasionally be busy in Windows.
            }
        };
        Grid.SetColumn(copyBtn, 1);

        grid.Children.Add(stack);
        grid.Children.Add(copyBtn);
        AddressList.Children.Add(grid);
    }

    private void UseQualified_Click(object sender, RoutedEventArgs e)
    {
        OverrideChanged = true;
        NewOverride = "qualified";
        DialogResult = true;
    }

    private void Ignore_Click(object sender, RoutedEventArgs e)
    {
        OverrideChanged = true;
        NewOverride = "ignore";
        DialogResult = true;
    }

    private void ResetOverride_Click(object sender, RoutedEventArgs e)
    {
        OverrideChanged = true;
        NewOverride = null;
        DialogResult = true;
    }

    private void ExitNode_Click(object sender, RoutedEventArgs e)
    {
        ExitNodeChanged = true;
        if (_offerCurrentlySelected)
        {
            NewExitProfileId = null;
            NewExitNodeId = null;
        }
        else
        {
            NewExitProfileId = _offerProfileId;
            NewExitNodeId = _offerNodeId;
        }
        DialogResult = true;
    }

    private void Close_Click(object sender, RoutedEventArgs e) => DialogResult = false;
}
