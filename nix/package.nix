{ lib, runCommand, rustPlatform, buildGo127Module, netbird-src, tailscale-src }:

let
  # go/ next to the patched clients, laid out as in the repository.
  goSource = runCommand "meshmux-go-source" { } ''
    mkdir -p $out/vendor
    cp -r ${../go} $out/go
    cp -r ${netbird-src} $out/vendor/netbird
    cp -r ${tailscale-src} $out/vendor/tailscale
    chmod -R u+w $out
    for p in ${../patches/netbird}/*.patch; do
      patch -d $out/vendor/netbird -p1 < $p
    done
  '';

  clients = buildGo127Module {
    pname = "meshmux-go";
    version = "0.1.0";
    src = goSource;
    modRoot = "go";
    proxyVendor = true;
    vendorHash = "sha256-NfSbhD4OCUs0LeCpTqr9JomAQWoPpptKMfbisXKEtRs=";
    # As in scripts/build-go.sh.
    buildPhase = ''
      runHook preBuild
      go build -buildmode=c-shared -trimpath -ldflags "-s -w -checklinkname=0" -o libmeshmux_go.so .
      runHook postBuild
    '';
    installPhase = ''
      install -Dm755 libmeshmux_go.so $out/lib/libmeshmux_go.so
      install -Dm644 meshmux_go.h $out/include/meshmux_go.h
    '';
    doCheck = false; # needs network access
  };
in
rustPlatform.buildRustPackage {
  pname = "meshmux";
  version = "0.1.0";
  src = lib.cleanSourceWith {
    src = ../core;
    filter = path: _: baseNameOf path != "target";
  };
  cargoLock.lockFile = ../core/Cargo.lock;
  env.MESHMUX_GO_LIB_DIR = "${clients}/lib";
  cargoBuildFlags = [ "-p" "meshmux-linux" ];
  cargoTestFlags = [ "-p" "meshmux" "-p" "meshmux-host" "-p" "meshmux-linux" ];
  # The binary looks for the clients in ../lib.
  postInstall = ''
    mkdir -p $out/lib
    ln -s ${clients}/lib/libmeshmux_go.so $out/lib/
  '';
  passthru = { inherit clients; };
  meta = {
    description = "Several NetBird and Tailscale accounts through one tunnel";
    mainProgram = "meshmux";
    platforms = lib.platforms.linux;
  };
}
