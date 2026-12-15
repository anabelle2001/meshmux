{
  description = "meshmux: several NetBird and Tailscale accounts through one tunnel";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # The same commits as the submodules in vendor/ (scripts/check-pins.sh).
    # Inputs rather than submodules so that plain `nix build` finds them.
    netbird-src = { url = "github:netbirdio/netbird/27ae3fa4dd0a6de7e9ace81dffa3b87d6de74c31"; flake = false; };
    tailscale-src = { url = "github:tailscale/tailscale/9427c4b5d01e9f0374794cfa58dd3afd987f617a"; flake = false; };
  };

  outputs = { self, nixpkgs, netbird-src, tailscale-src }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      meshmux = pkgs.callPackage ./nix/package.nix { inherit netbird-src tailscale-src; };
      vm = nixpkgs.lib.nixosSystem {
        inherit system;
        modules = [ self.nixosModules.default ./nix/vm.nix ];
      };
    in
    {
      packages.${system} = {
        default = meshmux;
        inherit meshmux;
        # A small disk image for virt-manager, see scripts/vm.sh.
        vm-image = import "${nixpkgs}/nixos/lib/make-disk-image.nix" {
          inherit pkgs;
          inherit (nixpkgs) lib;
          inherit (vm) config;
          format = "qcow2";
          partitionTableType = "legacy";
          additionalSpace = "2G";
          copyChannel = false;
        };
      };

      # Exit nodes and device access end to end: nix build .#checks.x86_64-linux.exit-nodes
      checks.${system}.exit-nodes = import ./nix/tests.nix { inherit pkgs meshmux; module = self.nixosModules.default; };

      nixosModules.default = { ... }: {
        imports = [ ./nix/module.nix ];
        services.meshmux.package = nixpkgs.lib.mkDefault meshmux;
      };

      nixosConfigurations.vm = vm;
    };
}
