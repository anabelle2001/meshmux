using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Shapes;
using Meshmux.Client;

namespace Meshmux.App;

public partial class MainWindow : Window
{
    private readonly PipeClient _client;
    private readonly CancellationTokenSource _pollCts = new();

    private DaemonStatus? _status;
    private string? _lastServiceError;
    private bool _hadServiceConnection;
    private string? _selectedProfileId;
    private bool _pollingStarted;
    private bool _updatingMasterSwitch;
    private bool _updatingExitNode;

    private sealed record ExitOption(string? ProfileId, string? NodeId, string Label)
    {
        public override string ToString() => Label;
    }

    // Auto-open login page once a freshly requested login_url arrives.
    private string? _pendingLoginProfileId;
    private ulong _pendingLoginPagesBefore;

    public bool AllowClose { get; set; }

    public event Action<DaemonStatus>? StatusUpdated;
    public event Action? ServiceUnavailable;
    public event Action? QuitRequested;

    public MainWindow(PipeClient client)
    {
        InitializeComponent();
        _client = client;
        Loaded += (_, _) => StartBackgroundPolling();
        Closing += MainWindow_Closing;
    }

    public void StartBackgroundPolling()
    {
        if (_pollingStarted) return;
        _pollingStarted = true;
        _ = PollLoopAsync(_pollCts.Token);
    }

    private void MainWindow_Closing(object? sender, CancelEventArgs e)
    {
        if (!AllowClose)
        {
            e.Cancel = true;
            Hide();
            return;
        }
        _pollCts.Cancel();
    }

    public void ToggleEnabledFromTray(bool enabled)
    {
        _ = RunCommandAsync(() => _client.SetEnabledAsync(enabled));
    }

    private async Task PollLoopAsync(CancellationToken ct)
    {
        while (!ct.IsCancellationRequested)
        {
            await RefreshStatusOnceAsync(ct);
            int delayMs = _pendingLoginProfileId is not null ? 500 : 2000;
            try
            {
                await Task.Delay(delayMs, ct);
            }
            catch (OperationCanceledException)
            {
                break;
            }
        }
    }

    private async Task RefreshStatusOnceAsync(CancellationToken ct = default)
    {
        try
        {
            var status = await _client.GetStatusAsync(ct);
            await Dispatcher.InvokeAsync(() => ApplyStatus(status));
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            string? crashLine = await Task.Run(
                () => ServiceHelper.ExtractLastFailureSummary(ServiceHelper.TryReadRecentServiceLog(16 * 1024, 80)),
                ct);
            await Dispatcher.InvokeAsync(() => ApplyUnavailable(ex.Message, crashLine));
        }
    }

    private void ApplyUnavailable(string message, string? crashLine = null)
    {
        _status = null;
        _lastServiceError = string.IsNullOrWhiteSpace(crashLine)
            ? message
            : $"{message}\nLast service log: {crashLine}";
        ServiceBanner.Visibility = Visibility.Visible;
        ServiceBannerTitle.Text = !string.IsNullOrWhiteSpace(crashLine)
            ? "The meshmux background service crashed"
            : _hadServiceConnection
                ? "Lost connection to the meshmux background service"
                : "The meshmux background service isn't running";
        ServiceBannerDetail.Text = string.IsNullOrWhiteSpace(crashLine)
            ? message
            : $"{message}\nLast service error: {crashLine}";
        ProblemsBanner.Visibility = Visibility.Collapsed;
        ExitNodeBar.Visibility = Visibility.Collapsed;

        HeaderSubtitle.Text = !string.IsNullOrWhiteSpace(crashLine) ? "Service crashed" : "Service stopped";
        _updatingMasterSwitch = true;
        MasterSwitch.IsChecked = false;
        MasterSwitch.IsEnabled = false;
        _updatingMasterSwitch = false;
        AddNetworkButton.IsEnabled = false;
        PingButton.IsEnabled = false;

        ProfilesPanel.Children.Clear();
        DevicesPanel.Children.Clear();
        DevicesPanel.Children.Add(MakeMutedText("Start the meshmux service to manage networks and devices."));

        ServiceUnavailable?.Invoke();
    }

    private void ApplyStatus(DaemonStatus status)
    {
        _status = status;
        _hadServiceConnection = true;
        _lastServiceError = null;
        ServiceBanner.Visibility = Visibility.Collapsed;

        // Check if we were waiting for a fresh login page to auto-open.
        if (_pendingLoginProfileId is not null)
        {
            var waiting = status.ById(_pendingLoginProfileId);
            if (waiting is null || waiting.State == "connected" || waiting.Mode == "off")
            {
                _pendingLoginProfileId = null;
            }
            else if (waiting.LoginPages > _pendingLoginPagesBefore && !string.IsNullOrWhiteSpace(waiting.LoginUrl))
            {
                string url = waiting.LoginUrl;
                _pendingLoginProfileId = null;
                ServiceHelper.OpenBrowser(url);
                ShowToast($"Opened sign-in page for {waiting.Name} in your browser.");
            }
        }

        if (_selectedProfileId is not null && status.ById(_selectedProfileId) is null)
            _selectedProfileId = null;

        int connectedCount = status.Profiles.Count(p => p.State == "connected");
        int deviceCount = status.Profiles.Sum(p => p.Devices.Count);
        HeaderSubtitle.Text = !status.Enabled
            ? "Paused — profiles keep their modes while Off"
            : status.Profiles.Count == 0
                ? "Ready — add a NetBird or Tailscale network to begin"
                : $"{connectedCount} of {status.Profiles.Count} connected · {deviceCount} {(deviceCount == 1 ? "device" : "devices")}";

        _updatingMasterSwitch = true;
        MasterSwitch.IsEnabled = true;
        MasterSwitch.IsChecked = status.Enabled;
        MasterSwitch.Content = status.Enabled ? "On" : "Off";
        _updatingMasterSwitch = false;

        AddNetworkButton.IsEnabled = true;
        PingButton.IsEnabled = status.Enabled && connectedCount > 0;

        RenderBanners(status);
        RenderExitNodeBar(status);
        RenderProfiles(status);
        RenderDevices(status);

        StatusUpdated?.Invoke(status);
    }

    private void RenderBanners(DaemonStatus status)
    {
        var notes = new List<string>();
        foreach (string p in status.Problems)
            notes.Add(p);

        if (status.Conflicts.Count > 0)
        {
            foreach (var c in status.Conflicts)
            {
                string winner = status.NameOf(c.Winner);
                string loser = status.NameOf(c.Loser);
                if (c.Reason.Kind == "peer_addresses" && c.Reason.Addrs is { Count: > 0 })
                {
                    notes.Add($"Address overlap between {winner} and {loser} ({string.Join(", ", c.Reason.Addrs)}). Click a marked device to resolve.");
                }
                else if (c.Reason.Kind == "prefix")
                {
                    notes.Add($"Route overlap between {winner} ({c.Reason.Winner}) and {loser} ({c.Reason.Loser}); {winner} takes priority.");
                }
            }
        }

        if (notes.Count == 0)
        {
            ProblemsBanner.Visibility = Visibility.Collapsed;
        }
        else
        {
            ProblemsTitle.Text = status.Problems.Count > 0 ? "Network setup warning" : "Address overlap";
            ProblemsText.Text = string.Join("\n", notes);
            ProblemsBanner.Visibility = Visibility.Visible;
        }
    }

    private void RenderProfiles(DaemonStatus status)
    {
        ProfilesPanel.Children.Clear();
        AllNetworksBtn.Visibility = _selectedProfileId is null ? Visibility.Collapsed : Visibility.Visible;

        if (status.Profiles.Count == 0)
        {
            var emptyCard = new Border
            {
                Background = (Brush)FindResource("SubtleSurfaceBrush"),
                BorderBrush = (Brush)FindResource("CardBorderBrush"),
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(10),
                Padding = new Thickness(18),
            };
            var stack = new StackPanel();
            stack.Children.Add(new TextBlock
            {
                Text = "No networks configured",
                FontWeight = FontWeights.SemiBold,
                FontSize = 14,
                Margin = new Thickness(0, 0, 0, 4),
            });
            stack.Children.Add(new TextBlock
            {
                Text = "Add a NetBird or Tailscale account to connect several networks through one Windows tunnel.",
                FontSize = 12.5,
                Opacity = 0.72,
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 0, 0, 12),
            });
            var addBtn = new Button
            {
                Content = "+ Add network",
                HorizontalAlignment = HorizontalAlignment.Left,
                Padding = new Thickness(12, 6, 12, 6),
            };
            addBtn.Click += AddNetwork_Click;
            stack.Children.Add(addBtn);
            emptyCard.Child = stack;
            ProfilesPanel.Children.Add(emptyCard);
            return;
        }

        for (int i = 0; i < status.Profiles.Count; i++)
        {
            ProfilesPanel.Children.Add(BuildProfileCard(status.Profiles[i], i, status.Profiles.Count, status.Enabled));
        }
    }

    private Border BuildProfileCard(ProfileSnapshot profile, int index, int total, bool masterEnabled)
    {
        bool selected = _selectedProfileId == profile.Id;
        var card = new Border
        {
            Background = selected ? (Brush)FindResource("BrandSoftBrush") : (Brush)FindResource("SubtleSurfaceBrush"),
            BorderBrush = selected ? (Brush)FindResource("BrandBrush") : (Brush)FindResource("CardBorderBrush"),
            BorderThickness = new Thickness(selected ? 1.5 : 1),
            CornerRadius = new CornerRadius(10),
            Padding = new Thickness(14, 12, 14, 12),
            Margin = new Thickness(0, 0, 0, 10),
            Cursor = Cursors.Hand,
        };
        card.MouseLeftButtonUp += (_, _) =>
        {
            _selectedProfileId = _selectedProfileId == profile.Id ? null : profile.Id;
            if (_status is not null)
            {
                RenderProfiles(_status);
                RenderDevices(_status);
            }
        };

        var root = new StackPanel();

        // Top row: status dot + title + kind badge + actions
        var topRow = new Grid();
        topRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        topRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        topRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var dot = new Ellipse
        {
            Width = 10,
            Height = 10,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(0, 0, 9, 0),
            Fill = StateBrush(profile.State, masterEnabled),
        };
        Grid.SetColumn(dot, 0);

        var titleStack = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
        var nameLine = new StackPanel { Orientation = Orientation.Horizontal };
        nameLine.Children.Add(new TextBlock
        {
            Text = profile.Name,
            FontWeight = FontWeights.SemiBold,
            FontSize = 14,
            TextTrimming = TextTrimming.CharacterEllipsis,
        });
        var badge = new Border
        {
            Background = (Brush)FindResource("CardHoverBrush"),
            CornerRadius = new CornerRadius(4),
            Padding = new Thickness(6, 1, 6, 1),
            Margin = new Thickness(7, 1, 0, 0),
            VerticalAlignment = VerticalAlignment.Center,
            Child = new TextBlock
            {
                Text = profile.KindDisplay,
                FontSize = 11,
                Opacity = 0.78,
            },
        };
        nameLine.Children.Add(badge);
        titleStack.Children.Add(nameLine);

        string sub = $"{profile.Zone} · {FormatProfileSubtitle(profile, masterEnabled)}";
        titleStack.Children.Add(new TextBlock
        {
            Text = sub,
            FontSize = 12,
            Opacity = 0.72,
            TextTrimming = TextTrimming.CharacterEllipsis,
            Margin = new Thickness(0, 2, 0, 0),
        });
        Grid.SetColumn(titleStack, 1);

        var actions = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        if (total > 1)
        {
            var upBtn = new Button
            {
                Content = "↑",
                ToolTip = "Move up (higher priority)",
                Style = (Style)FindResource("SubtleIconButton"),
                IsEnabled = index > 0,
            };
            upBtn.Click += (_, ev) =>
            {
                ev.Handled = true;
                _ = RunCommandAsync(() => _client.MoveProfileAsync(profile.Id, up: true));
            };
            actions.Children.Add(upBtn);

            var downBtn = new Button
            {
                Content = "↓",
                ToolTip = "Move down (lower priority)",
                Style = (Style)FindResource("SubtleIconButton"),
                IsEnabled = index < total - 1,
            };
            downBtn.Click += (_, ev) =>
            {
                ev.Handled = true;
                _ = RunCommandAsync(() => _client.MoveProfileAsync(profile.Id, up: false));
            };
            actions.Children.Add(downBtn);
        }

        var editBtn = new Button
        {
            Content = "⚙",
            ToolTip = "Manage network",
            Style = (Style)FindResource("SubtleIconButton"),
        };
        editBtn.Click += (_, ev) =>
        {
            ev.Handled = true;
            OpenEditProfile(profile);
        };
        actions.Children.Add(editBtn);
        Grid.SetColumn(actions, 2);

        topRow.Children.Add(dot);
        topRow.Children.Add(titleStack);
        topRow.Children.Add(actions);
        root.Children.Add(topRow);

        // Mode segmented buttons: Off | Qualified | On
        var modeGrid = new Grid { Margin = new Thickness(0, 10, 0, 0) };
        modeGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        modeGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(4) });
        modeGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        modeGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(4) });
        modeGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        AddModeButton(modeGrid, 0, profile, "off", "Off");
        AddModeButton(modeGrid, 2, profile, "qualified", "Qualified");
        AddModeButton(modeGrid, 4, profile, "on", "On");
        root.Children.Add(modeGrid);

        // Inline Login callout
        if (masterEnabled && profile.Mode != "off" && profile.State == "needs_login")
        {
            var loginBar = new Border
            {
                Background = (Brush)FindResource("WarnSurfaceBrush"),
                BorderBrush = (Brush)FindResource("WarningBrush"),
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(6),
                Padding = new Thickness(10, 8, 10, 8),
                Margin = new Thickness(0, 10, 0, 0),
            };
            var loginStack = new StackPanel();
            var btnRow = new StackPanel { Orientation = Orientation.Horizontal };
            var signInBtn = new Button
            {
                Content = string.IsNullOrWhiteSpace(profile.LoginUrl) ? "Get sign-in link" : "Open sign-in page",
                Padding = new Thickness(10, 4, 10, 4),
                FontSize = 12,
            };
            signInBtn.Click += (_, ev) =>
            {
                ev.Handled = true;
                StartLoginFlow(profile, forceFresh: string.IsNullOrWhiteSpace(profile.LoginUrl));
            };
            btnRow.Children.Add(signInBtn);

            if (!string.IsNullOrWhiteSpace(profile.LoginCode))
            {
                var codeBtn = new Button
                {
                    Content = $"Code: {profile.LoginCode} (Copy)",
                    Margin = new Thickness(8, 0, 0, 0),
                    Padding = new Thickness(8, 4, 8, 4),
                    FontFamily = new FontFamily("Cascadia Mono, Consolas, Courier New"),
                    FontSize = 11.5,
                };
                codeBtn.Click += (_, ev) =>
                {
                    ev.Handled = true;
                    CopyToClipboard(profile.LoginCode);
                };
                btnRow.Children.Add(codeBtn);
            }
            loginStack.Children.Add(btnRow);
            loginBar.Child = loginStack;
            root.Children.Add(loginBar);
        }
        else if (masterEnabled && profile.Mode != "off" && profile.State == "needs_approval")
        {
            root.Children.Add(new TextBlock
            {
                Text = "Waiting for an administrator to approve this device.",
                FontSize = 12,
                Foreground = (Brush)FindResource("WarningBrush"),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 8, 0, 0),
            });
        }
        else if (masterEnabled && profile.Mode != "off" && profile.State == "error" && !string.IsNullOrWhiteSpace(profile.Error))
        {
            root.Children.Add(new TextBlock
            {
                Text = profile.Error,
                FontSize = 12,
                Foreground = (Brush)FindResource("ErrorBrush"),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 8, 0, 0),
            });
        }

        card.Child = root;
        return card;
    }

    private void AddModeButton(Grid grid, int col, ProfileSnapshot profile, string mode, string label)
    {
        bool active = string.Equals(profile.Mode, mode, StringComparison.OrdinalIgnoreCase);
        var btn = new Button
        {
            Content = label,
            Style = (Style)FindResource("ModePillButton"),
            HorizontalAlignment = HorizontalAlignment.Stretch,
        };
        if (active)
        {
            btn.Background = (Brush)FindResource("BrandBrush");
            btn.Foreground = Brushes.White;
            btn.BorderBrush = (Brush)FindResource("BrandDarkBrush");
            btn.FontWeight = FontWeights.SemiBold;
        }
        btn.Click += (_, ev) =>
        {
            ev.Handled = true;
            if (!active)
                _ = RunCommandAsync(() => _client.SetModeAsync(profile.Id, mode));
        };
        Grid.SetColumn(btn, col);
        grid.Children.Add(btn);
    }

    private void RenderDevices(DaemonStatus status)
    {
        DevicesPanel.Children.Clear();

        var selectedProfile = _selectedProfileId is null ? null : status.ById(_selectedProfileId);
        var sourceProfiles = selectedProfile is not null
            ? new List<ProfileSnapshot> { selectedProfile }
            : status.Profiles;

        string query = SearchBox.Text.Trim();
        var rows = new List<(ProfileSnapshot Profile, DeviceSnapshot Device)>();
        foreach (var p in sourceProfiles)
        {
            foreach (var d in p.Devices)
            {
                if (!string.IsNullOrEmpty(query) && !MatchesSearch(p, d, query))
                    continue;
                rows.Add((p, d));
            }
        }

        rows.Sort((a, b) =>
        {
            int onlineRank(bool? o) => o == true ? 0 : o is null ? 1 : 2;
            int cmp = onlineRank(a.Device.Online).CompareTo(onlineRank(b.Device.Online));
            if (cmp != 0) return cmp;
            return string.Compare(a.Device.Name, b.Device.Name, StringComparison.OrdinalIgnoreCase);
        });

        DevicesHeader.Text = selectedProfile is null
            ? $"All devices ({rows.Count})"
            : $"{selectedProfile.Name} devices ({rows.Count})";

        if (rows.Count == 0)
        {
            string msg = !status.Enabled
                ? "Turn meshmux On to connect and see devices."
                : !string.IsNullOrEmpty(query)
                    ? $"No devices match \"{query}\"."
                    : selectedProfile is not null && selectedProfile.Mode == "off"
                        ? $"{selectedProfile.Name} is Off. Switch it to Qualified or On to see its devices."
                        : "No devices reported yet.";
            DevicesPanel.Children.Add(MakeMutedText(msg));
            return;
        }

        bool showProfileBadge = selectedProfile is null && status.Profiles.Count > 1;
        foreach (var (profile, device) in rows)
        {
            DevicesPanel.Children.Add(BuildDeviceRow(status, profile, device, showProfileBadge));
        }
    }

    private Border BuildDeviceRow(DaemonStatus status, ProfileSnapshot profile, DeviceSnapshot device, bool showProfileBadge)
    {
        var row = new Border
        {
            Background = Brushes.Transparent,
            BorderBrush = (Brush)FindResource("CardBorderBrush"),
            BorderThickness = new Thickness(0, 0, 0, 1),
            Padding = new Thickness(8, 8, 8, 8),
            Cursor = Cursors.Hand,
        };
        row.MouseEnter += (_, _) => row.Background = (Brush)FindResource("CardHoverBrush");
        row.MouseLeave += (_, _) => row.Background = Brushes.Transparent;
        row.MouseLeftButtonUp += (_, _) => OpenDeviceDetails(status, profile, device);

        var grid = new Grid();
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var dot = new Ellipse
        {
            Width = 9,
            Height = 9,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(0, 0, 10, 0),
        };
        if (device.Online == true)
            dot.Fill = (Brush)FindResource("OnlineBrush");
        else if (device.Online == false)
            dot.Fill = (Brush)FindResource("OfflineBrush");
        else
        {
            dot.Fill = Brushes.Transparent;
            dot.Stroke = (Brush)FindResource("OfflineBrush");
            dot.StrokeThickness = 1.5;
        }
        Grid.SetColumn(dot, 0);

        var left = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
        var titleLine = new StackPanel { Orientation = Orientation.Horizontal };
        titleLine.Children.Add(new TextBlock
        {
            Text = device.Name,
            FontWeight = FontWeights.SemiBold,
            FontSize = 13.5,
        });
        if (showProfileBadge)
        {
            titleLine.Children.Add(new Border
            {
                Background = (Brush)FindResource("CardHoverBrush"),
                CornerRadius = new CornerRadius(4),
                Padding = new Thickness(5, 1, 5, 1),
                Margin = new Thickness(7, 1, 0, 0),
                VerticalAlignment = VerticalAlignment.Center,
                Child = new TextBlock { Text = profile.Name, FontSize = 10.5, Opacity = 0.78 },
            });
        }
        if (device.NeedsCollisionDecision)
        {
            titleLine.Children.Add(new Border
            {
                Background = (Brush)FindResource("WarnSurfaceBrush"),
                BorderBrush = (Brush)FindResource("WarningBrush"),
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(4),
                Padding = new Thickness(5, 0, 5, 0),
                Margin = new Thickness(7, 1, 0, 0),
                VerticalAlignment = VerticalAlignment.Center,
                Child = new TextBlock { Text = "⚠ Collision", FontSize = 10.5, Foreground = (Brush)FindResource("WarningBrush") },
            });
        }
        left.Children.Add(titleLine);

        var subParts = new List<string>();
        if (!string.IsNullOrWhiteSpace(device.Dns))
            subParts.Add(device.Dns);
        if (!string.IsNullOrWhiteSpace(device.PrimaryAddress))
            subParts.Add(device.PrimaryAddress);
        left.Children.Add(new TextBlock
        {
            Text = string.Join("  ·  ", subParts),
            FontFamily = new FontFamily("Cascadia Mono, Consolas, Courier New"),
            FontSize = 11.5,
            Opacity = 0.72,
            TextTrimming = TextTrimming.CharacterEllipsis,
            Margin = new Thickness(0, 2, 0, 0),
        });
        Grid.SetColumn(left, 1);

        var right = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        if (device.Relayed is not null)
        {
            right.Children.Add(new TextBlock
            {
                Text = device.Relayed.Value ? "Relayed" : "Direct",
                FontSize = 11,
                Opacity = 0.58,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(0, 0, 8, 0),
            });
        }
        if (!string.IsNullOrEmpty(device.LatencyText))
        {
            right.Children.Add(new TextBlock
            {
                Text = device.LatencyText,
                FontFamily = new FontFamily("Cascadia Mono, Consolas, Courier New"),
                FontSize = 11.5,
                Opacity = 0.78,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(0, 0, 8, 0),
            });
        }
        string copyValue = !string.IsNullOrWhiteSpace(device.PrimaryAddress) ? device.PrimaryAddress : device.Dns;
        if (!string.IsNullOrWhiteSpace(copyValue))
        {
            var copyBtn = new Button
            {
                Content = "Copy",
                Style = (Style)FindResource("SubtleIconButton"),
                ToolTip = $"Copy {copyValue}",
            };
            copyBtn.Click += (_, ev) =>
            {
                ev.Handled = true;
                CopyToClipboard(copyValue);
            };
            right.Children.Add(copyBtn);
        }
        Grid.SetColumn(right, 2);

        grid.Children.Add(dot);
        grid.Children.Add(left);
        grid.Children.Add(right);
        row.Child = grid;
        return row;
    }

    private void StartLoginFlow(ProfileSnapshot profile, bool forceFresh)
    {
        if (!forceFresh && !string.IsNullOrWhiteSpace(profile.LoginUrl))
        {
            ServiceHelper.OpenBrowser(profile.LoginUrl);
            ShowToast($"Opened sign-in page for {profile.Name} in your browser.");
            return;
        }
        _pendingLoginProfileId = profile.Id;
        _pendingLoginPagesBefore = profile.LoginPages;
        ShowToast($"Requesting sign-in page for {profile.Name}...");
        _ = RunCommandAsync(() => _client.LoginAsync(profile.Id), quietSuccess: true);
    }

    private void OpenEditProfile(ProfileSnapshot profile)
    {
        if (_status is null) return;
        var dlg = new EditProfileWindow(profile, _status.Profiles) { Owner = this };
        if (dlg.ShowDialog() != true) return;

        switch (dlg.ChosenAction)
        {
            case EditProfileAction.Rename:
                _ = RunCommandAsync(() => _client.RenameProfileAsync(profile.Id, dlg.NewName, dlg.NewLabel));
                break;
            case EditProfileAction.SignIn:
                StartLoginFlow(profile, forceFresh: true);
                break;
            case EditProfileAction.SignOut:
                _ = RunCommandAsync(() => _client.LogoutAsync(profile.Id));
                break;
            case EditProfileAction.Remove:
                _ = RunCommandAsync(() => _client.RemoveProfileAsync(profile.Id));
                break;
        }
    }

    private void RenderExitNodeBar(DaemonStatus status)
    {
        var options = new List<ExitOption> { new(null, null, "None (direct internet)") };
        foreach (var p in status.Profiles)
        {
            foreach (var offer in p.ExitNodes)
                options.Add(new ExitOption(p.Id, offer.Id, $"{offer.Name} ({p.Name})"));
        }

        if (!status.CanUseExitNode || (options.Count == 1 && status.ExitNode is null))
        {
            ExitNodeBar.Visibility = Visibility.Collapsed;
            return;
        }

        // Include the selected exit node even if its network hasn't reported offers yet.
        if (status.ExitNode is not null &&
            !options.Any(o => o.ProfileId == status.ExitNode.Profile && o.NodeId == status.ExitNode.Node))
        {
            string label = $"{status.ExitNode.Name ?? status.ExitNode.Node} ({status.NameOf(status.ExitNode.Profile)})";
            options.Add(new ExitOption(status.ExitNode.Profile, status.ExitNode.Node, label));
        }

        _updatingExitNode = true;
        ExitNodeCombo.ItemsSource = options;
        var selected = status.ExitNode is null
            ? options[0]
            : options.FirstOrDefault(o => o.ProfileId == status.ExitNode.Profile && o.NodeId == status.ExitNode.Node) ?? options[0];
        ExitNodeCombo.SelectedItem = selected;
        _updatingExitNode = false;

        if (status.ExitNode is null)
        {
            ExitStatusDot.Fill = (Brush)FindResource("OfflineBrush");
            ExitStatusText.Text = "Internet traffic goes out directly";
        }
        else if (!string.IsNullOrWhiteSpace(status.ExitNode.Problem))
        {
            ExitStatusDot.Fill = (Brush)FindResource("ErrorBrush");
            ExitStatusText.Text = $"Warning: {status.ExitNode.Problem}";
        }
        else if (status.ExitNode.Active)
        {
            ExitStatusDot.Fill = (Brush)FindResource("OnlineBrush");
            ExitStatusText.Text = $"Active — internet traffic routed via {selected.Label}";
        }
        else if (status.ExitNode.Blocked)
        {
            ExitStatusDot.Fill = (Brush)FindResource("WarningBrush");
            ExitStatusText.Text = $"Internet blocked until {selected.Label} connects";
        }
        else
        {
            ExitStatusDot.Fill = (Brush)FindResource("WarningBrush");
            ExitStatusText.Text = $"Waiting for {selected.Label}";
        }

        ExitNodeBar.Visibility = Visibility.Visible;
    }

    private void ExitNodeCombo_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_updatingExitNode || ExitNodeCombo.SelectedItem is not ExitOption opt) return;
        _ = RunCommandAsync(() => _client.SetExitNodeAsync(opt.ProfileId, opt.NodeId));
    }

    private void OpenDeviceDetails(DaemonStatus status, ProfileSnapshot profile, DeviceSnapshot device)
    {
        var dlg = new DeviceWindow(status, profile, device) { Owner = this };
        if (dlg.ShowDialog() != true) return;
        if (dlg.OverrideChanged)
            _ = RunCommandAsync(() => _client.SetDeviceOverrideAsync(profile.Id, device.Id, dlg.NewOverride));
        else if (dlg.ExitNodeChanged)
            _ = RunCommandAsync(() => _client.SetExitNodeAsync(dlg.NewExitProfileId, dlg.NewExitNodeId));
    }

    private async void AddNetwork_Click(object sender, RoutedEventArgs e)
    {
        if (_status is null) return;
        var dlg = new AddProfileWindow(_status.Profiles) { Owner = this };
        if (dlg.ShowDialog() != true) return;

        try
        {
            string msg = await _client.AddProfileAsync(
                dlg.ProfileName,
                dlg.Kind,
                dlg.Label,
                dlg.Hostname,
                dlg.ServerUrl,
                dlg.AuthKeyValue);
            ShowToast(msg);

            string zone = $"{dlg.Label}.{(dlg.Kind == "tailscale" ? "tailscale6" : "netbird6")}";
            if (dlg.InitialMode != "off")
            {
                await _client.SetModeAsync(zone, dlg.InitialMode);
                if (string.IsNullOrWhiteSpace(dlg.AuthKeyValue))
                {
                    var latest = await _client.GetStatusAsync();
                    var added = latest.Profiles.FirstOrDefault(p => p.Zone == zone);
                    if (added is not null)
                    {
                        _pendingLoginProfileId = added.Id;
                        _pendingLoginPagesBefore = added.LoginPages;
                        await _client.LoginAsync(added.Id);
                        ShowToast($"Added {dlg.ProfileName}. Waiting for browser sign-in page...");
                    }
                }
            }
            await RefreshStatusOnceAsync();
        }
        catch (Exception ex)
        {
            ShowToast($"Error: {ex.Message}");
            MessageBox.Show(this, ex.Message, "Could not add network", MessageBoxButton.OK, MessageBoxImage.Error);
        }
    }

    private void MasterSwitch_Click(object sender, RoutedEventArgs e)
    {
        if (_updatingMasterSwitch) return;
        bool on = MasterSwitch.IsChecked == true;
        _ = RunCommandAsync(() => _client.SetEnabledAsync(on));
    }

    private void Ping_Click(object sender, RoutedEventArgs e)
    {
        ShowToast("Measuring latency to devices...");
        _ = Task.Run(async () =>
        {
            try
            {
                await _client.PingAsync();
                await Task.Delay(700);
                await RefreshStatusOnceAsync();
            }
            catch (Exception ex)
            {
                await Dispatcher.InvokeAsync(() => ShowToast($"Ping failed: {ex.Message}"));
            }
        });
    }

    private void Diagnostics_Click(object sender, RoutedEventArgs e)
    {
        var dlg = new DiagnosticsWindow(_status, _lastServiceError) { Owner = this };
        dlg.ShowDialog();
        _ = RefreshStatusOnceAsync();
    }

    private async void StartService_Click(object sender, RoutedEventArgs e)
    {
        StartServiceBtn.IsEnabled = false;
        StartServiceBtn.Content = "Starting...";
        ShowToast("Starting the meshmux service...");
        bool ok = await ServiceHelper.StartOrInstallServiceElevatedAsync();
        StartServiceBtn.Content = "Start service (Admin)";
        StartServiceBtn.IsEnabled = true;
        if (ok)
        {
            ShowToast("meshmux service started.");
            await Task.Delay(500);
            await RefreshStatusOnceAsync();
        }
        else
        {
            ShowToast("Service start was cancelled or failed.");
        }
    }

    private void RetryService_Click(object sender, RoutedEventArgs e) => _ = RefreshStatusOnceAsync();

    private void AllNetworks_Click(object sender, RoutedEventArgs e)
    {
        _selectedProfileId = null;
        if (_status is not null)
        {
            RenderProfiles(_status);
            RenderDevices(_status);
        }
    }

    private void SearchBox_TextChanged(object sender, TextChangedEventArgs e)
    {
        if (_status is not null)
            RenderDevices(_status);
    }

    private void Quit_Click(object sender, RoutedEventArgs e) => QuitRequested?.Invoke();

    private async Task RunCommandAsync(Func<Task<string>> action, bool quietSuccess = false)
    {
        try
        {
            string msg = await action();
            if (!quietSuccess)
                ShowToast(msg);
            await RefreshStatusOnceAsync();
        }
        catch (Exception ex)
        {
            ShowToast($"Error: {ex.Message}");
        }
    }

    private void CopyToClipboard(string text)
    {
        try
        {
            Clipboard.SetText(text);
            ShowToast($"Copied {text}");
        }
        catch
        {
            ShowToast("Clipboard is busy; try again.");
        }
    }

    private void ShowToast(string message) => ToastText.Text = message;

    private Brush StateBrush(string state, bool masterEnabled)
    {
        if (!masterEnabled) return (Brush)FindResource("OfflineBrush");
        return state switch
        {
            "connected" => (Brush)FindResource("OnlineBrush"),
            "needs_login" or "needs_approval" or "starting" => (Brush)FindResource("WarningBrush"),
            "error" => (Brush)FindResource("ErrorBrush"),
            _ => (Brush)FindResource("OfflineBrush"),
        };
    }

    private static string FormatProfileSubtitle(ProfileSnapshot p, bool masterEnabled)
    {
        if (!masterEnabled) return "Paused";
        return p.State switch
        {
            "connected" => string.IsNullOrWhiteSpace(p.Address) ? "Connected" : p.Address,
            "needs_login" => "Needs sign-in",
            "needs_approval" => "Needs approval",
            "starting" => "Connecting...",
            "error" => "Error",
            "stopped" => "Stopped",
            _ => "Off",
        };
    }

    private static bool MatchesSearch(ProfileSnapshot p, DeviceSnapshot d, string query) =>
        d.Name.Contains(query, StringComparison.OrdinalIgnoreCase)
        || d.Dns.Contains(query, StringComparison.OrdinalIgnoreCase)
        || d.QualifiedName.Contains(query, StringComparison.OrdinalIgnoreCase)
        || (d.V4?.Contains(query, StringComparison.OrdinalIgnoreCase) ?? false)
        || (d.V6?.Contains(query, StringComparison.OrdinalIgnoreCase) ?? false)
        || (d.QualifiedV6?.Contains(query, StringComparison.OrdinalIgnoreCase) ?? false)
        || p.Name.Contains(query, StringComparison.OrdinalIgnoreCase);

    private static TextBlock MakeMutedText(string text) => new()
    {
        Text = text,
        FontSize = 13,
        Opacity = 0.65,
        TextWrapping = TextWrapping.Wrap,
        Margin = new Thickness(4, 16, 4, 4),
    };
}
