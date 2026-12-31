# Linux package repositories

MeshMux publishes the daemon and GTK app for x86-64 Debian and Fedora.
The repositories are at <https://anabelle2001.github.io/meshmux/apt/> and
<https://anabelle2001.github.io/meshmux/rpm/>. Install just `meshmux` if you
don't need the GTK app.

## Get the signing key

Run this in a temporary directory. It requires `curl` and `gpg`.

```sh
curl -fsSLO https://anabelle2001.github.io/meshmux/meshmux-linux.asc
gpg --show-keys --fingerprint meshmux-linux.asc
```

Continue only if the file contains one key with this fingerprint:

```text
2EF4 9E96 7F09 1064 F622  8B33 2C83 D039 2B24 2319
```

## Debian

```sh
sudo install -Dm644 meshmux-linux.asc /etc/apt/keyrings/meshmux-linux.asc
echo 'deb [arch=amd64 signed-by=/etc/apt/keyrings/meshmux-linux.asc] https://anabelle2001.github.io/meshmux/apt/ /' |
  sudo tee /etc/apt/sources.list.d/meshmux.list >/dev/null
sudo apt update
sudo apt install meshmux meshmux-gtk
```

APT checks signed repository metadata and matches the package hashes against
that metadata. Update with `sudo apt update && sudo apt upgrade`.

## Fedora

```sh
sudo install -Dm644 meshmux-linux.asc /etc/pki/rpm-gpg/RPM-GPG-KEY-meshmux
sudo tee /etc/yum.repos.d/meshmux.repo >/dev/null <<'EOF'
[meshmux]
name=MeshMux stable
baseurl=https://anabelle2001.github.io/meshmux/rpm/
enabled=1
repo_gpgcheck=1
gpgcheck=1
gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-meshmux
EOF
sudo dnf install meshmux meshmux-gtk
```

DNF checks both repository metadata and package signatures. It may prompt
to import the same key for each check. Update with `sudo dnf upgrade`.

## Publishing

In **Settings > Pages**, set the source to **GitHub Actions**. Restrict both
the `linux-repository-signing` and `github-pages` environments to the `main`
branch. Store the dedicated Linux signing key as an ASCII-armored private
key in the `linux-repository-signing` environment secret
`LINUX_REPOSITORY_SIGNING_KEY`. Keep an encrypted copy outside the checkout.
RPM and APT use the same Linux key; Android has a separate signing setup.

Once the workflow is on `main`, a successful tag-push Release run triggers
**Publish Linux repositories**. The tag must be a stable `vMAJOR.MINOR.PATCH`
release, resolve to the successful run's commit on `main`, and be GitHub's
latest stable release. The publisher checks the release asset digests and
creates signed APT metadata, signed RPMs and signed DNF metadata. Each
deployment replaces the previous package set with the current stable version.

To republish after a transient failure, run **Publish Linux repositories**
manually on `main`. It selects the latest stable release and requires the same
successful Release run. If the signing key ever changes, update the pinned
fingerprint in `scripts/build-linux-repositories.sh` and this guide, and tell
existing users to verify and install the replacement key before upgrading.
