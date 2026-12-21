using System.Text.Json;
using Meshmux.Client;

static void Assert(bool cond, string message)
{
    if (!cond) throw new Exception($"ASSERTION FAILED: {message}");
}

// 1. Labels validation matches meshmux::valid_label
Assert(Labels.IsValid("work"), "work valid");
Assert(Labels.IsValid("home-nb-1"), "home-nb-1 valid");
Assert(!Labels.IsValid(""), "empty invalid");
Assert(!Labels.IsValid("-lead"), "leading dash invalid");
Assert(!Labels.IsValid("trail-"), "trailing dash invalid");
Assert(!Labels.IsValid("Upper"), "uppercase invalid");
Assert(!Labels.IsValid("has space"), "space invalid");
Assert(Labels.FromName("Home NB (2)") == "home-nb-2", $"fromName got {Labels.FromName("Home NB (2)")}");
Assert(Labels.QualifiedExample("netbird", "work") == "laptop.work.netbird6", "netbird example");
Assert(Labels.QualifiedExample("tailscale", "home") == "laptop.home.tailscale6", "tailscale example");

// 2. Pipe name normalization
Assert(PipeClient.NormalizePipeName(@"\\.\pipe\meshmux") == "meshmux", "strip prefix");
Assert(PipeClient.NormalizePipeName("meshmux-custom") == "meshmux-custom", "plain name");

// 3. DaemonStatus deserialization matches Rust daemon JSON exactly
const string statusReply = """
{
  "ok": {
    "enabled": true,
    "can_use_exit_node": false,
    "problems": ["IPv6 is turned off in Windows"],
    "conflicts": [
      {
        "winner": "aaaa1111bbbb2222",
        "loser": "cccc3333dddd4444",
        "reason": { "kind": "peer_addresses", "addrs": ["100.64.0.5"] }
      }
    ],
    "exit_node": null,
    "profiles": [
      {
        "id": "aaaa1111bbbb2222",
        "name": "Home NB",
        "label": "home",
        "kind": "netbird",
        "mode": "on",
        "login_pages": 2,
        "state": "connected",
        "address": "100.108.0.10",
        "login_url": null,
        "login_code": null,
        "error": null,
        "peers": 1,
        "domain": "netbird.cloud",
        "account": { "name": "alice@example.com", "sso": true },
        "exit_nodes": [],
        "devices": [
          {
            "id": "nas.netbird.cloud",
            "name": "nas",
            "online": true,
            "relayed": false,
            "dns": "nas.netbird.cloud",
            "v4": "100.64.0.5",
            "v6": null,
            "network_v4": "100.64.0.5",
            "network_v6": null,
            "qualified_name": "nas.home.netbird6",
            "qualified_v6": "fd11:2233:4455:1::6440:5",
            "qualified": false,
            "override": null,
            "latency_ms": 12.4,
            "collisions": [
              {
                "profile": "cccc3333dddd4444",
                "peer": "nas.ts.net",
                "addrs": ["100.64.0.5"],
                "other_wins": false
              }
            ]
          }
        ]
      }
    ]
  }
}
""";

var okEl = PipeClient.ParseReply(statusReply);
var status = okEl.Deserialize<DaemonStatus>(ProtocolJson.Options)!;
Assert(status.Enabled, "enabled");
Assert(!status.CanUseExitNode, "can_use_exit_node false on windows");
Assert(status.Problems.Count == 1, "problems count");
Assert(status.Conflicts.Count == 1 && status.Conflicts[0].Reason.Kind == "peer_addresses", "conflicts parsed");
Assert(status.Profiles.Count == 1, "1 profile");
var p = status.Profiles[0];
Assert(p.Name == "Home NB" && p.Zone == "home.netbird6", "profile fields");
Assert(p.LoginPages == 2, "login_pages");
Assert(p.Account is { Name: "alice@example.com", Sso: true }, "account");
Assert(p.Devices.Count == 1, "1 device");
var d = p.Devices[0];
Assert(d.LatencyText == "12 ms", $"latency {d.LatencyText}");
Assert(d.NeedsCollisionDecision, "needs collision decision");
Assert(d.Collisions[0].Peer == "nas.ts.net" && !d.Collisions[0].OtherWins, "collision fields");

// 4. Error reply throws DaemonErrorException
try
{
    PipeClient.ParseReply("""{"error":"no profile \"nope\""}""");
    Assert(false, "should have thrown");
}
catch (DaemonErrorException ex)
{
    Assert(ex.Message.Contains("no profile"), $"error message: {ex.Message}");
}

Console.WriteLine("All Meshmux.Client protocol tests passed.");
