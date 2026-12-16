#!/usr/bin/env bash
# Everything that can be checked in a minute or two, without root: formatting,
# lints and tests of the Rust and Go code, the Linux routing rules against the
# real kernel (in a private network namespace), and the app's unit tests.
#
# Needs scripts/build-go.sh to have run. The end-to-end test takes longer:
#   nix build .#checks.x86_64-linux.exit-nodes
set -euo pipefail
cd "$(dirname "$0")/.."

export MESHMUX_GO_LIB_DIR="$PWD/build/go/host" LD_LIBRARY_PATH="$PWD/build/go/host"
lib=build/go/host/libmeshmux_go.so
if [[ -n "$(find go patches -newer "$lib" -type f ! -name '*_test.go' ! -name '*.md' -print -quit)" ]]; then
  echo "$lib is older than its sources: run scripts/build-go.sh host" >&2
  exit 1
fi
(
  cd core
  cargo fmt --check
  cargo clippy --workspace --all-features --all-targets -- -D warnings
  cargo clippy -p meshmux --no-default-features -- -D warnings
  RUSTDOCFLAGS="-D warnings" cargo doc --quiet --workspace --no-deps
  cargo test --quiet --workspace --all-features
  unshare --map-root-user --net cargo test --quiet --offline -p meshmux-linux -- --ignored
)
(
  cd go
  test -z "$(gofmt -l ./*.go)"
  go vet .
  go test .
)
if [[ -n "${ANDROID_HOME:-}" ]]; then
  (cd android && ./gradlew --quiet :app:testDebugUnitTest)
else
  echo "ANDROID_HOME isn't set: skipped the app's tests"
fi
echo "All good."
