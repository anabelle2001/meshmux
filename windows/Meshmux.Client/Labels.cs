using System.Text;

namespace Meshmux.Client;

/// <summary>
/// DNS label rules matching <c>meshmux::valid_label</c> in Rust.
/// </summary>
public static class Labels
{
    public static bool IsValid(string? label)
    {
        if (string.IsNullOrEmpty(label) || label.Length > 63)
            return false;
        if (label[0] == '-' || label[^1] == '-')
            return false;
        foreach (char c in label)
        {
            bool ok = (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '-';
            if (!ok) return false;
        }
        return true;
    }

    public static string FromName(string? name)
    {
        if (string.IsNullOrWhiteSpace(name))
            return "";
        var sb = new StringBuilder();
        bool lastDash = true;
        foreach (char raw in name.Trim().ToLowerInvariant())
        {
            if ((raw >= 'a' && raw <= 'z') || (raw >= '0' && raw <= '9'))
            {
                sb.Append(raw);
                lastDash = false;
            }
            else if (!lastDash)
            {
                sb.Append('-');
                lastDash = true;
            }
            if (sb.Length >= 63)
                break;
        }
        return sb.ToString().TrimEnd('-');
    }

    public static string QualifiedExample(string kind, string? label)
    {
        string suffix = string.Equals(kind, "tailscale", StringComparison.OrdinalIgnoreCase)
            ? "tailscale6"
            : "netbird6";
        string clean = string.IsNullOrWhiteSpace(label) ? "name" : label.Trim();
        return $"laptop.{clean}.{suffix}";
    }
}
