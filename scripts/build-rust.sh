#!/usr/bin/env bash
# Builds libmeshmux_jni.so for Android and copies it, with libmeshmux_go.so,
# into android/app/src/main/jniLibs/<abi>/.
#
# Run scripts/build-go.sh first. Set ABIS to limit the build, e.g.
#   ABIS=x86_64 scripts/build-rust.sh
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
: "${ANDROID_NDK_HOME:=$HOME/Android/Sdk/ndk/28.2.13676358}"
: "${ANDROID_API:=26}"
: "${ABIS:=arm64-v8a x86_64}"
: "${PROFILE:=release}"
toolchain="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"

for abi in $ABIS; do
  case "$abi" in
    arm64-v8a) triple=aarch64-linux-android ;;
    x86_64) triple=x86_64-linux-android ;;
    *) echo "unsupported ABI $abi" >&2; exit 1 ;;
  esac
  go_dir="$root/build/go/$abi"
  if [[ ! -f "$go_dir/libmeshmux_go.so" ]]; then
    echo "missing $go_dir/libmeshmux_go.so: run scripts/build-go.sh first" >&2
    exit 1
  fi
  upper="$(echo "$triple" | tr 'a-z-' 'A-Z_')"
  export "CARGO_TARGET_${upper}_LINKER=$toolchain/${triple}${ANDROID_API}-clang"
  export "CC_${triple//-/_}=$toolchain/${triple}${ANDROID_API}-clang"
  export "AR_${triple//-/_}=$toolchain/llvm-ar"
  flag=(); [[ "$PROFILE" == release ]] && flag=(--release)
  MESHMUX_GO_LIB_DIR="$go_dir" cargo build --manifest-path "$root/core/Cargo.toml" \
    -p meshmux-jni --target "$triple" "${flag[@]}"
  out="$root/android/app/src/main/jniLibs/$abi"
  mkdir -p "$out"
  cp "$root/core/target/$triple/$PROFILE/libmeshmux_jni.so" "$go_dir/libmeshmux_go.so" "$out/"
  echo "$abi: $(du -h "$out/libmeshmux_jni.so" | cut -f1) jni, $(du -h "$out/libmeshmux_go.so" | cut -f1) go"
done
