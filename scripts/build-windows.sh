#!/usr/bin/env bash
# Builds the native Windows 11 meshmux package:
#   - build/go/windows-x86_64/meshmux_go.dll (Go NetBird + Tailscale clients)
#   - core/target/x86_64-pc-windows-gnullvm/release/meshmux.exe (service + CLI)
#   - build/windows/meshmux-ui.exe (self-contained .NET 10 WPF desktop + tray app)
#   - build/windows/meshmux-<version>-setup.exe (self-extracting Windows 11 installer)
#   - build/windows/meshmux-<version>-windows-x64.zip (portable archive)
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
version="${MESHMUX_VERSION:-0.3.5}"
tools="${MESHMUX_TOOLS:-$HOME/.cache/meshmux-tools}"

export PATH="$tools/llvm-mingw/bin:$tools/dotnet:$HOME/.local/go/bin:$HOME/go/bin:$PATH"

wintun_dll="$tools/wintun/wintun/bin/amd64/wintun.dll"
if [[ ! -f "$wintun_dll" ]]; then
  echo "Missing $wintun_dll (download wintun 0.14.1 from https://www.wintun.net)" >&2
  exit 1
fi

go_dll="$root/build/go/windows-x86_64/meshmux_go.dll"
if [[ ! -f "$go_dll" || -n "$(find "$root/go" "$root/patches" -newer "$go_dll" -type f ! -name '*_test.go' ! -name '*.md' -print -quit)" ]]; then
  echo "==> Building meshmux_go.dll (windows-x86_64)"
  "$root/scripts/build-go.sh" windows-x86_64
fi

echo "==> Building meshmux.exe (release, x86_64-pc-windows-gnullvm)"
(cd "$root/core" && cargo build --release --target x86_64-pc-windows-gnullvm -p meshmux-windows)

echo "==> Building meshmux-ui.exe (.NET 10 WPF self-contained win-x64)"
stage="$root/build/windows/stage"
rm -rf "$stage"
mkdir -p "$stage"
dotnet publish "$root/windows/Meshmux.App/Meshmux.App.csproj" \
  -c Release -r win-x64 --self-contained true \
  -p:PublishSingleFile=true \
  -p:IncludeNativeLibrariesForSelfExtract=true \
  -p:EnableCompressionInSingleFile=true \
  -p:DebugType=none \
  -p:Version="$version" \
  -o "$stage/ui"

echo "==> Building meshmux-setup stub (release, x86_64-pc-windows-gnullvm)"
(cd "$root/windows/installer" && cargo build --release --target x86_64-pc-windows-gnullvm)

cp "$root/core/target/x86_64-pc-windows-gnullvm/release/meshmux.exe" "$stage/meshmux.exe"
cp "$go_dll" "$stage/meshmux_go.dll"
cp "$wintun_dll" "$stage/wintun.dll"
cp "$stage/ui/meshmux-ui.exe" "$stage/meshmux-ui.exe"
cp "$root/windows/assets/meshmux.ico" "$stage/meshmux.ico"

out_dir="$root/build/windows"
setup_exe="$out_dir/meshmux-${version}-setup.exe"
zip_file="$out_dir/meshmux-${version}-windows-x64.zip"
stub_exe="$root/windows/installer/target/x86_64-pc-windows-gnullvm/release/meshmux-setup.exe"

echo "==> Packing $setup_exe and $zip_file"
python3 - "$stub_exe" "$stage" "$setup_exe" "$zip_file" <<'PY'
import gzip, io, os, struct, sys, zipfile, zlib

stub_path, stage_dir, out_setup, out_zip = sys.argv[1:5]
files = ["meshmux.exe", "meshmux_go.dll", "wintun.dll", "meshmux-ui.exe", "meshmux.ico"]

# 1. Build gzipped bundle payload matching windows/installer/src/archive.rs
raw = io.BytesIO()
with gzip.GzipFile(fileobj=raw, mode="wb", compresslevel=6, mtime=0) as gz:
    for name in files:
        p = os.path.join(stage_dir, name)
        data = open(p, "rb").read()
        nb = name.encode("utf-8")
        gz.write(struct.pack("<H", len(nb)))
        gz.write(nb)
        gz.write(struct.pack("<Q", len(data)))
        gz.write(data)
    gz.write(struct.pack("<H", 0))

payload = raw.getvalue()
crc = zlib.crc32(payload) & 0xFFFFFFFF

with open(stub_path, "rb") as f:
    stub = f.read()

with open(out_setup, "wb") as out:
    out.write(stub)
    out.write(payload)
    out.write(b"MMUXPKG1")
    out.write(struct.pack("<Q", len(payload)))
    out.write(struct.pack("<I", crc))

# 2. Also create a portable zip
with zipfile.ZipFile(out_zip, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as zf:
    for name in files:
        zf.write(os.path.join(stage_dir, name), arcname=f"meshmux/{name}")

print(f"Created {out_setup} ({os.path.getsize(out_setup) / (1024*1024):.1f} MiB)")
print(f"Created {out_zip} ({os.path.getsize(out_zip) / (1024*1024):.1f} MiB)")
PY

ls -lh "$setup_exe" "$zip_file"
