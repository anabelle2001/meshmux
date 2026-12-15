# A small machine for trying the Linux CLI, see scripts/vm.sh.
{ lib, modulesPath, pkgs, ... }:

{
  imports = [
    "${modulesPath}/profiles/qemu-guest.nix"
    "${modulesPath}/profiles/minimal.nix"
  ];

  system.stateVersion = "26.11";
  networking.hostName = "meshmux-vm";

  boot.loader.grub.device = "/dev/vda";
  boot.loader.timeout = 1;
  boot.growPartition = true;
  boot.kernelParams = [ "console=tty0" "console=ttyS0,115200" ];
  fileSystems."/" = { device = "/dev/disk/by-label/nixos"; fsType = "ext4"; autoResize = true; };

  services.meshmux = { enable = true; users = [ "mesh" ]; };

  # No passwords: the console logs in by itself, and SSH takes only the keys
  # scripts/vm.sh puts in through the guest agent.
  users.users.mesh = { isNormalUser = true; extraGroups = [ "wheel" "systemd-journal" ]; };
  security.sudo.wheelNeedsPassword = false;
  services.getty.autologinUser = "mesh";
  services.openssh = { enable = true; settings.PasswordAuthentication = false; };
  services.qemuGuest.enable = true;

  environment.systemPackages = with pkgs; [ curl dnsutils jq netcat tcpdump ];
  users.motd = ''

    meshmux is running. Try:
      meshmux add netbird work && meshmux mode work on && meshmux login work
      meshmux status | devices | exit-node | up | down | --help

  '';

  documentation.enable = lib.mkForce false;
  nix.enable = false;
}
