using System.IO.Pipes;
using System.Security.Principal;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Meshmux.Client;

/// <summary>
/// Talks to the meshmux Windows service over its named pipe (<c>\\.\pipe\meshmux</c>).
/// Each call sends one JSON line and reads one JSON reply line.
/// </summary>
public sealed class PipeClient
{
    private static readonly UTF8Encoding Utf8NoBom = new(encoderShouldEmitUTF8Identifier: false);
    private readonly string _pipeName;

    public PipeClient(string? pipePathOrName = null)
    {
        string raw = pipePathOrName
            ?? Environment.GetEnvironmentVariable("MESHMUX_SOCKET")
            ?? @"\\.\pipe\meshmux";
        _pipeName = NormalizePipeName(raw);
    }

    public static string NormalizePipeName(string pathOrName)
    {
        const string prefix = @"\\.\pipe\";
        if (pathOrName.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
            return pathOrName[prefix.Length..];
        return pathOrName;
    }

    public Task<DaemonStatus> GetStatusAsync(CancellationToken ct = default) =>
        CallAsync<DaemonStatus>(new JsonObject { ["cmd"] = "status" }, ct);

    public Task<string> SetEnabledAsync(bool on, CancellationToken ct = default) =>
        CallMessageAsync(new JsonObject { ["cmd"] = "enable", ["on"] = on }, ct);

    public Task<string> SetModeAsync(string profile, string mode, CancellationToken ct = default) =>
        CallMessageAsync(new JsonObject { ["cmd"] = "mode", ["profile"] = profile, ["mode"] = mode }, ct);

    public Task<string> AddProfileAsync(
        string name,
        string kind,
        string label,
        string hostname,
        string? serverUrl,
        string? key,
        CancellationToken ct = default)
    {
        var backend = new JsonObject
        {
            ["hostname"] = string.IsNullOrWhiteSpace(hostname)
                ? Environment.MachineName.ToLowerInvariant()
                : hostname.Trim(),
        };
        bool isNetBird = string.Equals(kind, "netbird", StringComparison.OrdinalIgnoreCase);
        if (!string.IsNullOrWhiteSpace(serverUrl))
            backend[isNetBird ? "management_url" : "control_url"] = serverUrl.Trim();
        if (!string.IsNullOrWhiteSpace(key))
            backend[isNetBird ? "setup_key" : "auth_key"] = key.Trim();

        return CallMessageAsync(new JsonObject
        {
            ["cmd"] = "add",
            ["name"] = name.Trim(),
            ["kind"] = isNetBird ? "netbird" : "tailscale",
            ["label"] = label.Trim(),
            ["backend"] = backend,
        }, ct);
    }

    public Task<string> RenameProfileAsync(string profile, string name, string label, CancellationToken ct = default) =>
        CallMessageAsync(new JsonObject
        {
            ["cmd"] = "rename",
            ["profile"] = profile,
            ["name"] = name.Trim(),
            ["label"] = label.Trim(),
        }, ct);

    public Task<string> MoveProfileAsync(string profile, bool up, CancellationToken ct = default) =>
        CallMessageAsync(new JsonObject
        {
            ["cmd"] = "move",
            ["profile"] = profile,
            ["up"] = up,
        }, ct);

    public Task<string> RemoveProfileAsync(string profile, CancellationToken ct = default) =>
        CallMessageAsync(new JsonObject
        {
            ["cmd"] = "remove",
            ["profile"] = profile,
        }, ct);

    public Task<string> PingAsync(CancellationToken ct = default) =>
        CallMessageAsync(new JsonObject { ["cmd"] = "ping" }, ct);

    public Task<string> LoginAsync(string profile, CancellationToken ct = default) =>
        CallMessageAsync(new JsonObject { ["cmd"] = "login", ["profile"] = profile }, ct);

    public Task<string> LogoutAsync(string profile, CancellationToken ct = default) =>
        CallMessageAsync(new JsonObject { ["cmd"] = "logout", ["profile"] = profile }, ct);

    public Task<string> SetExitNodeAsync(string? profile, string? node, CancellationToken ct = default) =>
        CallMessageAsync(new JsonObject
        {
            ["cmd"] = "exit_node",
            ["profile"] = profile,
            ["node"] = node,
        }, ct);

    public Task<string> SetDeviceOverrideAsync(string profile, string device, string? choice, CancellationToken ct = default) =>
        CallMessageAsync(new JsonObject
        {
            ["cmd"] = "device",
            ["profile"] = profile,
            ["device"] = device,
            ["choice"] = choice,
        }, ct);

    public async Task<string> CallMessageAsync(JsonObject request, CancellationToken ct = default)
    {
        var ok = await CallRawAsync(request, ct).ConfigureAwait(false);
        return ok.ValueKind == JsonValueKind.String ? ok.GetString() ?? "done" : ok.ToString();
    }

    public async Task<T> CallAsync<T>(JsonObject request, CancellationToken ct = default)
    {
        var ok = await CallRawAsync(request, ct).ConfigureAwait(false);
        return ok.Deserialize<T>(ProtocolJson.Options)
            ?? throw new DaemonErrorException("Empty response from meshmux service.");
    }

    public async Task<JsonElement> CallRawAsync(JsonObject request, CancellationToken ct = default)
    {
        string payload = request.ToJsonString();
        string? replyLine = await SendAndReceiveLineAsync(payload, ct).ConfigureAwait(false);
        return ParseReply(replyLine);
    }

    public static JsonElement ParseReply(string? replyLine)
    {
        if (string.IsNullOrWhiteSpace(replyLine))
            throw new DaemonUnavailableException("The meshmux service closed the connection without replying.");
        using var doc = JsonDocument.Parse(replyLine);
        var root = doc.RootElement;
        if (root.TryGetProperty("error", out var err) && err.ValueKind == JsonValueKind.String)
            throw new DaemonErrorException(err.GetString() ?? "Unknown error");
        if (root.TryGetProperty("ok", out var ok))
            return ok.Clone();
        throw new DaemonErrorException("Unexpected reply from meshmux service.");
    }

    private async Task<string?> SendAndReceiveLineAsync(string requestLine, CancellationToken ct)
    {
        try
        {
            await using var pipe = new NamedPipeClientStream(
                ".",
                _pipeName,
                PipeDirection.InOut,
                PipeOptions.Asynchronous,
                TokenImpersonationLevel.Identification);

            await pipe.ConnectAsync(2000, ct).ConfigureAwait(false);

            using var writer = new StreamWriter(pipe, Utf8NoBom, bufferSize: 4096, leaveOpen: true)
            {
                NewLine = "\n",
                AutoFlush = true,
            };
            using var reader = new StreamReader(pipe, Utf8NoBom, detectEncodingFromByteOrderMarks: false, bufferSize: 8192, leaveOpen: true);

            await writer.WriteLineAsync(requestLine.AsMemory(), ct).ConfigureAwait(false);
            return await reader.ReadLineAsync(ct).ConfigureAwait(false);
        }
        catch (TimeoutException ex)
        {
            throw new DaemonUnavailableException("The meshmux service is not responding.", ex);
        }
        catch (FileNotFoundException ex)
        {
            throw new DaemonUnavailableException("The meshmux service is not running.", ex);
        }
        catch (IOException ex)
        {
            throw new DaemonUnavailableException($"Could not reach the meshmux service: {ex.Message}", ex);
        }
    }
}
