#!/usr/bin/env bash
# Builds libmeshmux_go.so (go/) into build/go/<abi>/ for the host and Android.
#
#   scripts/build-go.sh                 host, arm64-v8a, x86_64
#   scripts/build-go.sh host x86_64     only those
#
# ABIs: host (the build machine, for tests), arm64-v8a, x86_64, armeabi-v7a.
# Environment: ANDROID_NDK_HOME (default ~/Android/Sdk/ndk/28.2.13676358),
# ANDROID_API (default 26), GO_TAGS (extra build tags).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$HOME/.local/go/bin:$HOME/go/bin:$PATH"
export GOPATH="${GOPATH:-$HOME/go}"
export GOFLAGS="${GOFLAGS:--trimpath}"
ndk="${ANDROID_NDK_HOME:-$HOME/Android/Sdk/ndk/28.2.13676358}"
api="${ANDROID_API:-26}"
toolchain="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin"

abis=("$@")
[ ${#abis[@]} -gt 0 ] || abis=(host arm64-v8a x86_64)

"$root/scripts/apply-patches.sh"

# -checklinkname=0: github.com/wlynxg/anet (NetBird's Android interface
# listing) uses go:linkname into package net, which Go 1.23+ refuses by default.
ldflags="-s -w -checklinkname=0"

build() {
	local abi="$1"
	local out="$root/build/go/$abi"
	mkdir -p "$out"
	echo "==> $abi"
	(cd "$root/go" && go build -buildmode=c-shared -tags "${GO_TAGS:-}" \
		-ldflags "$ldflags" -o "$out/libmeshmux_go.so" .)
	# The header is the hand-written contract, not cgo's generated one
	# (which lacks the const qualifiers); keep cgo's for reference.
	mv "$out/libmeshmux_go.h" "$out/libmeshmux_go.cgo.h"
	cp "$root/go/meshmux_go.h" "$out/meshmux_go.h"
	ls -l "$out/libmeshmux_go.so"
}

for abi in "${abis[@]}"; do
	case "$abi" in
		host)
			CGO_ENABLED=1 GOOS= GOARCH= build host ;;
		arm64-v8a)
			CGO_ENABLED=1 GOOS=android GOARCH=arm64 \
				CC="$toolchain/aarch64-linux-android${api}-clang" build "$abi" ;;
		x86_64)
			CGO_ENABLED=1 GOOS=android GOARCH=amd64 \
				CC="$toolchain/x86_64-linux-android${api}-clang" build "$abi" ;;
		armeabi-v7a)
			CGO_ENABLED=1 GOOS=android GOARCH=arm GOARM=7 \
				CC="$toolchain/armv7a-linux-androideabi${api}-clang" build "$abi" ;;
		windows-x86_64)
			mkdir -p "$root/build/go/windows-x86_64"
			echo "==> windows-x86_64"
			(cd "$root/go" && CGO_ENABLED=1 GOOS=windows GOARCH=amd64 \
				CC="${WINDOWS_CC:-x86_64-w64-mingw32-gcc}" \
				go build -buildmode=c-shared -tags "${GO_TAGS:-}" \
				-ldflags "$ldflags" -o "$root/build/go/windows-x86_64/meshmux_go.dll" .)
			cp "$root/go/meshmux_go.h" "$root/build/go/windows-x86_64/meshmux_go.h"
			ls -l "$root/build/go/windows-x86_64/meshmux_go.dll" ;;
		*)
			echo "unknown ABI: $abi" >&2; exit 2 ;;
	esac
done
