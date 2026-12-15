#!/usr/bin/env bash
# Checks that flake.nix builds the same client versions as the submodules.
set -euo pipefail
cd "$(dirname "$0")/.."
for name in netbird tailscale; do
  rev="$(git rev-parse ":vendor/$name")"
  grep -q "$name/$rev\"" flake.nix || { echo "flake.nix: $name-src should be at $rev" >&2; exit 1; }
done
echo "pins match"
