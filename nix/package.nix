{ lib, runCommand, rustPlatform, buildGo127Module, netbird-src, tailscale-src }:

let
  # go/ next to the patched clients, laid out as in the repository.
  goSource = runCommand "meshmux-go-source" { } ''
    mkdir -p $out/vendor
    cp -r ${../go} $out/go
    cp -r ${../tests} $out/tests
    cp -r ${netbird-src} $out/vendor/netbird
    cp -r ${tailscale-src} $out/vendor/tailscale
    chmod -R u+w $out
    for p in ${../patches/netbird}/*.patch; do
      patch -d $out/vendor/netbird -p1 < $p
    done
    for p in ${../patches/tailscale}/*.patch; do
      patch -d $out/vendor/tailscale -p1 < $p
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

  # See tests/netbird-server; used by nix/tests.nix.
  netbirdTestServer = buildGo127Module {
    pname = "netbird-test-server";
    version = "0.1.0";
    src = goSource;
    modRoot = "tests/netbird-server";
    proxyVendor = true;
    vendorHash = "sha256-DMYv68hNNz9fNgjKSPt8il1kc/AmxJZvTLELz/nv2A0=";
    buildPhase = "go test -c -o netbird-test-server .";
    installPhase = ''
      install -Dm755 netbird-test-server -t $out/bin
      install -Dm644 ../../vendor/netbird/client/testdata/store.sql -t $out/share
    '';
    doCheck = false;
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
  passthru = { inherit clients netbirdTestServer; };
  meta = {
    description = "Several NetBird and Tailscale accounts through one tunnel";
    mainProgram = "meshmux";
    platforms = lib.platforms.linux;
  };
}
