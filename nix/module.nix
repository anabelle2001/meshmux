{ config, lib, pkgs, ... }:

let
  cfg = config.services.meshmux;
in
{
  options.services.meshmux = {
    enable = lib.mkEnableOption "meshmux, several NetBird and Tailscale accounts at once";
    package = lib.mkOption {
      type = lib.types.package;
      description = "The meshmux package to use.";
    };
    users = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Users who may control meshmux with the `meshmux` command. Root always can.";
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];
    environment.variables.MESHMUX_SOCKET = "/run/meshmux/control.sock";

    # Its own user, because the exit node rules exempt this user's traffic
    # from the tunnel (core/meshmux-linux/src/net.rs).
    users.users.meshmux = { isSystemUser = true; group = "meshmux"; };
    users.groups.meshmux.members = cfg.users;

    systemd.services.meshmux = {
      description = "meshmux";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      after = [ "network-online.target" "systemd-resolved.service" ];
      path = [ pkgs.iproute2 config.systemd.package ];
      environment = {
        MESHMUX_DIR = "/var/lib/meshmux";
        MESHMUX_SOCKET = "/run/meshmux/control.sock";
        HOME = "/var/lib/meshmux";
      };
      serviceConfig = {
        ExecStart = "${lib.getExe cfg.package} run --headless";
        Restart = "on-failure";
        RestartSec = 2;
        User = "meshmux";
        Group = "meshmux";
        StateDirectory = "meshmux";
        StateDirectoryMode = "0700";
        RuntimeDirectory = "meshmux";
        AmbientCapabilities = [ "CAP_NET_ADMIN" "CAP_NET_RAW" ];
        CapabilityBoundingSet = [ "CAP_NET_ADMIN" "CAP_NET_RAW" ];
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
      };
    };

    # Split DNS: only names that belong to a network go to meshmux.
    services.resolved.enable = true;
    security.polkit.enable = true;
    security.polkit.extraConfig = ''
      polkit.addRule(function(action, subject) {
        if (action.id.indexOf("org.freedesktop.resolve1.") == 0 && subject.user == "meshmux")
          return polkit.Result.YES;
      });
    '';

    # meshmux manages its interface itself. Otherwise dhcpcd drops the DNS
    # settings whenever an address changes.
    networking.dhcpcd.denyInterfaces = [ "meshmux0" ];
    systemd.network.networks."50-meshmux" = {
      matchConfig.Name = "meshmux0";
      linkConfig = { Unmanaged = true; ActivationPolicy = "manual"; };
    };
    networking.networkmanager.unmanaged = [ "meshmux0" ];

    # With an exit node, replies to the clients' own packets come in on an
    # interface the default route doesn't point at.
    networking.firewall.checkReversePath = "loose";
  };
}
