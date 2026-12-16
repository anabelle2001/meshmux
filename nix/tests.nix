# Four machines: "client" runs meshmux with a NetBird and a Tailscale network.
# "gateway" is in both and is an exit node in both. "internet" says who is
# asking. "server" runs the two control servers and is the client's router.
#
#   client --- lan (1) --- server, gateway --- wan (2) --- internet
{ pkgs, module, meshmux }:

let
  setupKey = "A2C8E62B-38F5-4553-B31E-DD66C696CEBB"; # from NetBird's test data
  certs = pkgs.runCommand "test-certs" { nativeBuildInputs = [ pkgs.openssl ]; } ''
    mkdir $out
    openssl req -x509 -newkey rsa:2048 -nodes -days 36500 -subj /CN=server \
      -addext "subjectAltName=DNS:server" -keyout $out/key.pem -out $out/cert.pem
  '';
  # Not on the gateway's own network: Tailscale exit nodes refuse to forward there.
  toInternet = [{ address = "203.0.113.0"; prefixLength = 24; via = "192.168.2.3"; }];
  common = {
    networking.firewall.enable = false;
    security.pki.certificateFiles = [ "${certs}/cert.pem" ];
  };
in
pkgs.testers.runNixOSTest {
  name = "meshmux-exit-nodes";

  nodes = {
    client = { nodes, lib, ... }: {
      imports = [ common module ];
      virtualisation.vlans = [ 1 ];
      networking.defaultGateway = { address = nodes.server.networking.primaryIPAddress; interface = "eth1"; };
      services.meshmux.enable = true;
      # The part that matters for exit nodes; everything else is allowed above.
      networking.firewall = { enable = lib.mkForce true; };
      environment.systemPackages = [ pkgs.jq ];
    };

    gateway = {
      imports = [ common ];
      virtualisation.vlans = [ 1 2 ];
      networking.interfaces.eth2.ipv4.routes = toInternet;
      services.tailscale = { enable = true; useRoutingFeatures = "server"; };
      environment.systemPackages = [ pkgs.netbird pkgs.nftables pkgs.iproute2 ];
      boot.kernel.sysctl."net.ipv4.ip_forward" = 1;
    };

    internet = { nodes, ... }: {
      imports = [ common ];
      virtualisation.vlans = [ 2 ];
      networking.interfaces.eth1.ipv4.addresses = [{ address = "203.0.113.1"; prefixLength = 32; }];
      networking.interfaces.eth1.ipv4.routes = [{ address = "192.168.1.0"; prefixLength = 24; via = "192.168.2.4"; }];
      services.nginx.enable = true;
      services.nginx.virtualHosts.default.locations."/".return = "200 $remote_addr";
    };

    server = {
      imports = [ common ];
      virtualisation.vlans = [ 1 2 ];
      networking.interfaces.eth2.ipv4.routes = toInternet;
      boot.kernel.sysctl."net.ipv4.ip_forward" = 1;
      services.nginx = {
        enable = true;
        recommendedProxySettings = true;
        virtualHosts.server = {
          addSSL = true;
          sslCertificate = "${certs}/cert.pem";
          sslCertificateKey = "${certs}/key.pem";
          locations."/" = { proxyPass = "http://127.0.0.1:8080"; proxyWebsockets = true; };
          locations."/whoami".return = "200 $remote_addr";
        };
      };
      services.headscale = {
        enable = true;
        port = 8080;
        settings = {
          server_url = "https://server";
          # Apart from NetBird's 100.64.0.0/16: the gateway runs the ordinary
          # clients of both, which can't share a range.
          prefixes.v4 = "100.80.0.0/16";
          derp.server = { enabled = true; region_id = 999; stun_listen_addr = "0.0.0.0:3478"; };
          derp.urls = [ ];
          dns = { base_domain = "tailnet.test"; magic_dns = true; override_local_dns = false; };
        };
      };
      systemd.services.netbird-test-server = {
        wantedBy = [ "multi-user.target" ];
        environment = {
          NETBIRD_TEST_HOST = "server";
          NETBIRD_TEST_SQL = "${meshmux.netbirdTestServer}/share/store.sql";
        };
        serviceConfig = {
          ExecStart = "${meshmux.netbirdTestServer}/bin/netbird-test-server -test.v -test.timeout 0";
          PrivateTmp = true;
        };
      };
    };
  };

  testScript = { nodes, ... }: ''
    import json

    DIRECT = "192.168.1.1"       # the client itself
    VIA_GATEWAY = "192.168.2.2"  # the gateway's side of the wan
    INTERNET = "http://203.0.113.1/"

    def status():
        return json.loads(client.succeed("meshmux status --json"))

    def seen_as():
        return client.succeed(f"curl -sS --max-time 10 {INTERNET}").strip()

    def wait_seen_as(address):
        client.wait_until_succeeds(f"test \"$(curl -s --max-time 5 {INTERNET})\" = {address}", timeout=60)

    def rules():
        return client.succeed("ip -4 rule; ip -6 rule")

    start_all()
    server.wait_for_unit("headscale.service")
    server.wait_for_open_port(8080)
    server.wait_for_open_port(443)
    server.wait_for_open_port(33073)
    internet.wait_for_unit("nginx.service")
    client.wait_for_unit("meshmux.service")
    assert seen_as() == DIRECT

    with subtest("the gateway joins both networks as an exit node"):
        server.succeed("headscale users create test")
        user = json.loads(server.succeed("headscale users list -o json"))[0]["id"]
        key = server.succeed(f"headscale preauthkeys create -u {user} --reusable").strip().splitlines()[-1]
        gateway.wait_for_unit("tailscaled.service")
        gateway.succeed(f"tailscale up --login-server https://server --authkey {key} --advertise-exit-node")
        node = json.loads(server.succeed("headscale nodes list -o json"))[0]["id"]
        server.succeed(f"headscale nodes approve-routes -i {node} -r 0.0.0.0/0,::/0")
        # Not the NixOS service: it starts out trying the public server.
        gateway.succeed("systemd-run -u netbird -E PATH=$PATH netbird up -F --log-file console --management-url http://server:33073 --setup-key ${setupKey}")
        server.wait_until_succeeds("journalctl -u netbird-test-server | grep 'gateway is an exit node'", timeout=60)

    with subtest("the client joins both, through the CLI"):
        client.succeed("meshmux add netbird nb --management-url http://server:33073 --setup-key ${setupKey}")
        client.succeed(f"meshmux add tailscale ts --control-url https://server --auth-key {key}")
        client.succeed("meshmux mode nb on", "meshmux mode ts qualified")
        client.wait_until_succeeds("meshmux status --json | jq -e '[.profiles[].state] == [\"connected\", \"connected\"]'", timeout=120)
        try:
            client.wait_until_succeeds("meshmux status --json | jq -e '[.profiles[].exit_nodes | length] == [1, 1]'", timeout=30)
        except Exception:
            print(client.succeed("meshmux status --json"))
            print(server.succeed("headscale nodes list-routes"))
            raise
        print(client.succeed("meshmux status; meshmux devices; meshmux exit-node"))

    with subtest("the gateway is reachable over each network"):
        client.wait_until_succeeds("ping -c1 -W5 gateway.netbird.test", timeout=60)
        client.wait_until_succeeds("ping -c1 -W5 gateway.ts.tailscale6", timeout=60)
        # nb is On: its Qualified names work next to its own.
        client.succeed("ping -c1 -W5 gateway.nb.netbird6", "ping -c1 -W5 gateway.netbird.test")
        client.wait_until_succeeds("meshmux status --json | jq -e '[.profiles[].devices[].online] == [true, true]'", timeout=60)
        assert seen_as() == DIRECT, "no exit node chosen yet"

    for name, profile in (("gateway-exit", "nb"), ("gateway", "ts")):
        with subtest(f"internet traffic through {profile}"):
            print(client.succeed(f"meshmux exit-node {name}"))
            wait_seen_as(VIA_GATEWAY)
            exit = status()["exit_node"]
            assert exit["active"] and exit["offered"], exit
            lan = client.succeed("curl -4sSk https://server/whoami").strip()
            assert lan == DIRECT, f"the LAN should be reached directly, not as {lan}"
            # The other network still works next to it.
            client.succeed("ping -c1 -W5 gateway.netbird.test", "ping -c1 -W5 gateway.ts.tailscale6")

    with subtest("a blocked exit node doesn't leak"):
        gateway.succeed("tailscale down")
        client.wait_until_fails(f"curl -s --max-time 3 {INTERNET}", timeout=30)
        gateway.succeed("tailscale up --login-server https://server --advertise-exit-node")
        wait_seen_as(VIA_GATEWAY)

    with subtest("the choice survives a restart"):
        client.succeed("systemctl restart meshmux")
        wait_seen_as(VIA_GATEWAY)

    with subtest("nothing leaks before the exit node is connected"):
        client.succeed("systemctl stop meshmux")
        server.succeed("systemctl stop headscale")
        client.succeed("systemctl start meshmux")
        client.wait_until_succeeds("meshmux status --json | jq -e .exit_node.blocked", timeout=30)
        client.fail(f"curl -s --max-time 3 {INTERNET}")
        assert client.succeed("curl -4sSk https://server/whoami").strip() == DIRECT, "the LAN still works"
        server.succeed("systemctl start headscale")
        wait_seen_as(VIA_GATEWAY)

    with subtest("nothing leaks when it crashes"):
        client.succeed("systemctl kill -s KILL meshmux")
        seen = set()
        while VIA_GATEWAY not in seen:
            seen.add(client.execute(f"curl -s --max-time 1 {INTERNET}")[1].strip())
        assert DIRECT not in seen, seen

    with subtest("removed rules come back, and so does the interface"):
        client.succeed("ip -4 rule del pref 5182")
        wait_seen_as(VIA_GATEWAY)
        client.succeed("ip link del meshmux0")
        wait_seen_as(VIA_GATEWAY)
        client.wait_until_succeeds("ping -c1 -W5 gateway.netbird.test", timeout=30)

    with subtest("a command for another configuration leaves this one alone"):
        client.succeed("MESHMUX_SOCKET=/tmp/nobody.sock MESHMUX_DIR=/tmp/other meshmux exit-node off")
        assert seen_as() == VIA_GATEWAY

    with subtest("down and up"):
        client.succeed("meshmux down")
        wait_seen_as(DIRECT)
        assert [p["state"] for p in status()["profiles"]] == ["off", "off"]
        client.succeed("meshmux up")
        wait_seen_as(VIA_GATEWAY)

    with subtest("turning it off and stopping clean up"):
        client.succeed("meshmux exit-node off")
        assert seen_as() == DIRECT
        assert "5252" not in rules()
        client.succeed("meshmux exit-node gateway-exit")
        wait_seen_as(VIA_GATEWAY)
        client.succeed("systemctl stop meshmux")
        assert "518" not in rules() and "5252" not in rules(), rules()
        assert seen_as() == DIRECT
  '';
}
