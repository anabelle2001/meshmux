using System;
using System.Collections.Generic;
using System.Linq;
using System.Windows;
using System.Windows.Controls;
using Meshmux.Client;

namespace Meshmux.App;

public enum EditProfileAction
{
    None,
    Rename,
    SignIn,
    SignOut,
    Remove,
}

public partial class EditProfileWindow : Window
{
    private readonly ProfileSnapshot _profile;
    private readonly IReadOnlyList<ProfileSnapshot> _all;

    public EditProfileAction ChosenAction { get; private set; } = EditProfileAction.None;
    public string NewName { get; private set; } = "";
    public string NewLabel { get; private set; } = "";

    public EditProfileWindow(ProfileSnapshot profile, IReadOnlyList<ProfileSnapshot> all)
    {
        InitializeComponent();
        _profile = profile;
        _all = all;

        TitleText.Text = profile.Name;
        KindBadge.Text = profile.KindDisplay;
        string addrPart = string.IsNullOrEmpty(profile.Address) ? "" : $" · {profile.Address}";
        string domainPart = string.IsNullOrEmpty(profile.Domain) ? "" : $" · {profile.Domain}";
        StatusSummary.Text = $"State: {FormatState(profile.State)} · Mode: {FormatMode(profile.Mode)}{addrPart}{domainPart}";

        NameBox.Text = profile.Name;
        LabelBox.Text = profile.Label;
        UpdatePreview();

        if (profile.Account is not null)
        {
            string who = string.IsNullOrWhiteSpace(profile.Account.Name) ? "" : $" ({profile.Account.Name})";
            AccountText.Text = profile.Account.Sso
                ? $"Authenticated with SSO{who}."
                : $"Authenticated with {(profile.IsNetBird ? "setup key" : "auth key")}{who}.";
        }
        else if (profile.State == "needs_login")
        {
            AccountText.Text = "Not signed in yet. Open the browser sign-in page to connect this PC.";
        }
        else if (profile.State == "needs_approval")
        {
            AccountText.Text = "Signed in, waiting for an administrator to approve this device.";
        }
        else
        {
            AccountText.Text = profile.Mode == "off"
                ? "Network is Off. Turn it to Qualified or On to connect or sign in."
                : $"Current state: {FormatState(profile.State)}.";
        }

        SignInButton.IsEnabled = profile.Mode != "off" && profile.State != "connected";
    }

    private void LabelBox_TextChanged(object sender, TextChangedEventArgs e) => UpdatePreview();

    private void UpdatePreview()
    {
        if (LabelPreview is null) return;
        LabelPreview.Text = $"Qualified example: {Labels.QualifiedExample(_profile.Kind, LabelBox.Text)}";
    }

    private void Cancel_Click(object sender, RoutedEventArgs e) => DialogResult = false;

    private void Save_Click(object sender, RoutedEventArgs e)
    {
        FormError.Visibility = Visibility.Collapsed;
        string name = NameBox.Text.Trim();
        string lbl = LabelBox.Text.Trim();
        if (string.IsNullOrEmpty(name))
        {
            ShowError("Display name cannot be empty.");
            return;
        }
        if (!Labels.IsValid(lbl))
        {
            ShowError("DNS label must use lowercase letters, digits, and hyphens only.");
            return;
        }
        if (_all.Any(p => p.Id != _profile.Id
                          && p.Kind.Equals(_profile.Kind, StringComparison.OrdinalIgnoreCase)
                          && p.Label.Equals(lbl, StringComparison.OrdinalIgnoreCase)))
        {
            ShowError($"Another {_profile.KindDisplay} profile already uses label \"{lbl}\".");
            return;
        }

        NewName = name;
        NewLabel = lbl;
        ChosenAction = EditProfileAction.Rename;
        DialogResult = true;
    }

    private void SignIn_Click(object sender, RoutedEventArgs e)
    {
        ChosenAction = EditProfileAction.SignIn;
        DialogResult = true;
    }

    private void SignOut_Click(object sender, RoutedEventArgs e)
    {
        var answer = MessageBox.Show(
            this,
            $"Sign out of \"{_profile.Name}\"?\n\nThis forgets this PC's account on {_profile.KindDisplay}. If the network is active, it will ask you to sign in again.",
            "Sign out",
            MessageBoxButton.YesNo,
            MessageBoxImage.Question);
        if (answer != MessageBoxResult.Yes) return;

        ChosenAction = EditProfileAction.SignOut;
        DialogResult = true;
    }

    private void Remove_Click(object sender, RoutedEventArgs e)
    {
        var answer = MessageBox.Show(
            this,
            $"Remove \"{_profile.Name}\" from meshmux?\n\nThis signs out and deletes this profile's local keys.",
            "Remove network",
            MessageBoxButton.YesNo,
            MessageBoxImage.Warning);
        if (answer != MessageBoxResult.Yes) return;

        ChosenAction = EditProfileAction.Remove;
        DialogResult = true;
    }

    private void ShowError(string msg)
    {
        FormError.Text = msg;
        FormError.Visibility = Visibility.Visible;
    }

    private static string FormatState(string s) => s switch
    {
        "connected" => "Connected",
        "needs_login" => "Needs sign-in",
        "needs_approval" => "Needs admin approval",
        "starting" => "Starting",
        "stopped" => "Stopped",
        "error" => "Error",
        _ => "Off",
    };

    private static string FormatMode(string m) => m switch
    {
        "on" => "On",
        "qualified" => "Qualified",
        _ => "Off",
    };
}
