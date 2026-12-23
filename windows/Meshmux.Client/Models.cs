using System.Text.Json;
using System.Text.Json.Serialization;

namespace Meshmux.Client;

public static class ProtocolJson
{
    public static readonly JsonSerializerOptions Options = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
    };
}

public sealed record DaemonStatus
{
    [JsonPropertyName("enabled")]
    public bool Enabled { get; init; }

    [JsonPropertyName("profiles")]
    public List<ProfileSnapshot> Profiles { get; init; } = [];

    [JsonPropertyName("conflicts")]
    public List<Conflict> Conflicts { get; init; } = [];

    [JsonPropertyName("exit_node")]
    public ExitSnapshot? ExitNode { get; init; }

    [JsonPropertyName("exit_policy")]
    public ExitPolicySnapshot? ExitPolicy { get; init; }

    [JsonPropertyName("problems")]
    public List<string> Problems { get; init; } = [];

    [JsonPropertyName("can_use_exit_node")]
    public bool CanUseExitNode { get; init; } = true;

    public ProfileSnapshot? ById(string id) => Profiles.FirstOrDefault(p => p.Id == id);
    public string NameOf(string id) => ById(id)?.Name ?? id;
}

public sealed record ProfileSnapshot
{
    [JsonPropertyName("id")]
    public string Id { get; init; } = "";

    [JsonPropertyName("name")]
    public string Name { get; init; } = "";

    [JsonPropertyName("label")]
    public string Label { get; init; } = "";

    /// <summary>"netbird" or "tailscale"</summary>
    [JsonPropertyName("kind")]
    public string Kind { get; init; } = "netbird";

    /// <summary>"off", "qualified", or "on"</summary>
    [JsonPropertyName("mode")]
    public string Mode { get; init; } = "off";

    [JsonPropertyName("login_pages")]
    public ulong LoginPages { get; init; }

    /// <summary>"off", "starting", "needs_login", "needs_approval", "connected", "stopped", "error"</summary>
    [JsonPropertyName("state")]
    public string State { get; init; } = "off";

    [JsonPropertyName("address")]
    public string? Address { get; init; }

    [JsonPropertyName("login_url")]
    public string? LoginUrl { get; init; }

    [JsonPropertyName("login_code")]
    public string? LoginCode { get; init; }

    [JsonPropertyName("error")]
    public string? Error { get; init; }

    [JsonPropertyName("peers")]
    public int Peers { get; init; }

    [JsonPropertyName("devices")]
    public List<DeviceSnapshot> Devices { get; init; } = [];

    [JsonPropertyName("exit_nodes")]
    public List<ExitNodeOffer> ExitNodes { get; init; } = [];

    [JsonPropertyName("account")]
    public AccountInfo? Account { get; init; }

    [JsonPropertyName("domain")]
    public string? Domain { get; init; }

    [JsonPropertyName("on_blocked_by")]
    public List<OnBlocker> OnBlockedBy { get; init; } = [];

    public bool IsNetBird => string.Equals(Kind, "netbird", StringComparison.OrdinalIgnoreCase);
    public string KindDisplay => IsNetBird ? "NetBird" : "Tailscale";
    public string QualifiedSuffix => IsNetBird ? "netbird6" : "tailscale6";
    public string Zone => $"{Label}.{QualifiedSuffix}";
}

public sealed record AccountInfo
{
    [JsonPropertyName("name")]
    public string? Name { get; init; }

    [JsonPropertyName("sso")]
    public bool Sso { get; init; }
}

public sealed record ExitNodeOffer
{
    [JsonPropertyName("id")]
    public string Id { get; init; } = "";

    [JsonPropertyName("name")]
    public string Name { get; init; } = "";

    [JsonPropertyName("peers")]
    public List<string> Peers { get; init; } = [];
}

public sealed record ExitSnapshot
{
    [JsonPropertyName("profile")]
    public string Profile { get; init; } = "";

    [JsonPropertyName("node")]
    public string Node { get; init; } = "";

    [JsonPropertyName("name")]
    public string? Name { get; init; }

    [JsonPropertyName("active")]
    public bool Active { get; init; }

    [JsonPropertyName("blocked")]
    public bool Blocked { get; init; }

    [JsonPropertyName("offered")]
    public bool Offered { get; init; }

    [JsonPropertyName("problem")]
    public string? Problem { get; init; }
}

public sealed record DeviceSnapshot
{
    [JsonPropertyName("id")]
    public string Id { get; init; } = "";

    [JsonPropertyName("name")]
    public string Name { get; init; } = "";

    [JsonPropertyName("online")]
    public bool? Online { get; init; }

    [JsonPropertyName("relayed")]
    public bool? Relayed { get; init; }

    [JsonPropertyName("dns")]
    public string Dns { get; init; } = "";

    [JsonPropertyName("v4")]
    public string? V4 { get; init; }

    [JsonPropertyName("v6")]
    public string? V6 { get; init; }

    [JsonPropertyName("network_v4")]
    public string? NetworkV4 { get; init; }

    [JsonPropertyName("network_v6")]
    public string? NetworkV6 { get; init; }

    [JsonPropertyName("qualified_name")]
    public string QualifiedName { get; init; } = "";

    [JsonPropertyName("qualified_v6")]
    public string? QualifiedV6 { get; init; }

    [JsonPropertyName("qualified")]
    public bool Qualified { get; init; }

    /// <summary>"qualified", "ignore", or null</summary>
    [JsonPropertyName("override")]
    public string? Override { get; init; }

    [JsonPropertyName("latency_ms")]
    public double? LatencyMs { get; init; }

    [JsonPropertyName("collisions")]
    public List<Collision> Collisions { get; init; } = [];

    [JsonPropertyName("connection")]
    public ConnectionInfo? Connection { get; init; }

    public bool NeedsCollisionDecision =>
        Collisions.Count > 0 && !string.Equals(Override, "ignore", StringComparison.OrdinalIgnoreCase);

    public string PrimaryAddress => V4 ?? V6 ?? QualifiedV6 ?? NetworkV4 ?? NetworkV6 ?? "";

    public string LatencyText => LatencyMs is null
        ? ""
        : LatencyMs < 1.0
            ? "< 1 ms"
            : $"{Math.Round(LatencyMs.Value)} ms";
}

public sealed record OnBlocker
{
    [JsonPropertyName("profile")]
    public string Profile { get; init; } = "";

    [JsonPropertyName("addrs")]
    public List<string> Addrs { get; init; } = [];
}

public sealed record ExitPolicySnapshot
{
    [JsonPropertyName("mode")]
    public string Mode { get; init; } = "disabled";

    [JsonPropertyName("nodes")]
    public List<ExitChoiceRef> Nodes { get; init; } = [];
}

public sealed record ExitChoiceRef
{
    [JsonPropertyName("profile")]
    public string Profile { get; init; } = "";

    [JsonPropertyName("node")]
    public string Node { get; init; } = "";
}

public sealed record ConnectionInfo
{
    [JsonPropertyName("protocol")]
    public string? Protocol { get; init; }

    [JsonPropertyName("crypto")]
    public string? Crypto { get; init; }

    [JsonPropertyName("nat_traversal")]
    public string? NatTraversal { get; init; }

    [JsonPropertyName("local_endpoint")]
    public string? LocalEndpoint { get; init; }

    [JsonPropertyName("remote_endpoint")]
    public string? RemoteEndpoint { get; init; }

    [JsonPropertyName("relay")]
    public string? Relay { get; init; }

    [JsonPropertyName("local_ice_type")]
    public string? LocalIceType { get; init; }

    [JsonPropertyName("remote_ice_type")]
    public string? RemoteIceType { get; init; }

    [JsonPropertyName("post_quantum")]
    public bool? PostQuantum { get; init; }

    [JsonPropertyName("last_handshake")]
    public long? LastHandshake { get; init; }

    [JsonPropertyName("rx_bytes")]
    public ulong? RxBytes { get; init; }

    [JsonPropertyName("tx_bytes")]
    public ulong? TxBytes { get; init; }
}

public sealed record Collision
{
    [JsonPropertyName("profile")]
    public string Profile { get; init; } = "";

    [JsonPropertyName("peer")]
    public string Peer { get; init; } = "";

    [JsonPropertyName("addrs")]
    public List<string> Addrs { get; init; } = [];

    [JsonPropertyName("other_wins")]
    public bool OtherWins { get; init; }
}

public sealed record Conflict
{
    [JsonPropertyName("winner")]
    public string Winner { get; init; } = "";

    [JsonPropertyName("loser")]
    public string Loser { get; init; } = "";

    [JsonPropertyName("reason")]
    public ConflictReason Reason { get; init; } = new();
}

public sealed record ConflictReason
{
    [JsonPropertyName("kind")]
    public string Kind { get; init; } = "";

    [JsonPropertyName("winner")]
    public string? Winner { get; init; }

    [JsonPropertyName("loser")]
    public string? Loser { get; init; }

    [JsonPropertyName("addrs")]
    public List<string>? Addrs { get; init; }
}

public sealed class DaemonUnavailableException : Exception
{
    public DaemonUnavailableException(string message, Exception? inner = null) : base(message, inner) { }
}

public sealed class DaemonErrorException : Exception
{
    public DaemonErrorException(string message) : base(message) { }
}
