#!/usr/bin/env bash
# Build a Pages artifact from the verified Linux packages and an imported key.
set -euo pipefail

packages=${1:?usage: build-linux-repositories.sh PACKAGES_DIR OUTPUT_DIR}
out=${2:?usage: build-linux-repositories.sh PACKAGES_DIR OUTPUT_DIR}
: "${GNUPGHOME:?Set GNUPGHOME to the directory containing the signing key}"
fingerprint=2EF49E967F091064F6228B332C83D0392B242319

mkdir "$out"
mkdir -p "$out/apt/pool/main" "$out/rpm"
cp "$packages/"*.deb "$out/apt/pool/main/"
cp "$packages/"*.rpm "$out/rpm/"
gpg --batch --armor --export "$fingerprint" > "$out/meshmux-linux.asc"
test -s "$out/meshmux-linux.asc"

(
    cd "$out/apt"
    apt-ftparchive packages pool/main > Packages
    gzip -n -9c Packages > Packages.gz
    apt-ftparchive \
        -o APT::FTPArchive::Release::Origin=MeshMux \
        -o APT::FTPArchive::Release::Label=MeshMux \
        -o APT::FTPArchive::Release::Suite=stable \
        -o APT::FTPArchive::Release::Codename=stable \
        -o APT::FTPArchive::Release::Architectures="amd64 all" \
        release . > Release
    gpg --batch --local-user "$fingerprint" --digest-algo SHA256 \
        --clearsign --output InRelease Release
    gpg --batch --local-user "$fingerprint" --digest-algo SHA256 \
        --armor --detach-sign --output Release.gpg Release
)

rpmsign --define "__gpg $(command -v gpg)" --define "_gpg_name $fingerprint" \
    --define "_gpg_digest_algo sha256" --addsign "$out/rpm/"*.rpm
createrepo_c "$out/rpm"
gpg --batch --local-user "$fingerprint" --digest-algo SHA256 --armor --detach-sign \
    "$out/rpm/repodata/repomd.xml"

cat > "$out/rpm/meshmux.repo" <<'EOF'
[meshmux]
name=MeshMux stable
baseurl=https://anabelle2001.github.io/meshmux/rpm/
enabled=1
repo_gpgcheck=1
gpgcheck=1
gpgkey=https://anabelle2001.github.io/meshmux/meshmux-linux.asc
EOF
