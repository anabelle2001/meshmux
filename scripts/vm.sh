#!/usr/bin/env bash
# A small NixOS machine running meshmux, managed by libvirt so it shows up in
# virt-manager (as "meshmux").
#
#   scripts/vm.sh create      # build the image and start the machine
#   scripts/vm.sh recreate    # same, replacing an existing one and its state
#   scripts/vm.sh ssh [CMD]   # log in as "mesh"
#   scripts/vm.sh delete
#
# The console in virt-manager logs in by itself. For SSH, the public key in
# $MESHMUX_VM_KEY (default: one made for this) is added through the guest agent.
set -euo pipefail
cd "$(dirname "$0")/.."

name="${MESHMUX_VM:-meshmux}"
pool="${MESHMUX_VM_POOL:-default}"
key="${MESHMUX_VM_KEY:-$HOME/.local/share/meshmux-nix/vm_ed25519}"
export LIBVIRT_DEFAULT_URI=qemu:///system

nix_build() {
  local args=(--extra-experimental-features "nix-command flakes") store=""
  if ! nix "${args[@]}" store info >/dev/null 2>&1; then
    # Not allowed to use the Nix daemon: build in a private store.
    store="$HOME/.local/share/meshmux-nix/root"
    args+=(--store "$store")
  fi
  echo "$store$(nix "${args[@]}" build --no-link --print-out-paths "$1")"
}

agent() { virsh qemu-agent-command "$name" "$1" 2>/dev/null; }

address() {
  virsh domifaddr "$name" 2>/dev/null | awk '/ipv4/ { sub("/.*", "", $4); print $4; exit }'
}

exists() { virsh dominfo "$name" >/dev/null 2>&1; }

delete() {
  exists || return 0
  # Only ever remove a machine this script made.
  if ! virsh desc "$name" | grep -q "scripts/vm.sh"; then
    echo "there is a different machine called $name; set MESHMUX_VM" >&2
    exit 1
  fi
  virsh destroy "$name" >/dev/null 2>&1 || true
  virsh undefine "$name" >/dev/null
  virsh vol-delete --pool "$pool" "$name.qcow2" >/dev/null 2>&1 || true
}

create() {
  if exists; then
    echo "$name already exists; use: $0 recreate" >&2
    exit 1
  fi
  echo "building the image..."
  local image size
  image="$(nix_build .#vm-image)/nixos.qcow2"
  size="$(qemu-img info --output=json "$image" | jq '."virtual-size"')"
  virsh vol-create-as "$pool" "$name.qcow2" "$size" --format qcow2 >/dev/null
  virsh vol-upload --pool "$pool" "$name.qcow2" "$image"
  virt-install --name "$name" --metadata description="meshmux test machine, made by scripts/vm.sh" \
    --memory 1024 --vcpus 2 --import --osinfo linux2022 \
    --disk "vol=$pool/$name.qcow2,bus=virtio" --network network=default,model=virtio \
    --channel unix,target.type=virtio,target.name=org.qemu.guest_agent.0 \
    --graphics spice --video virtio --noautoconsole >/dev/null

  echo "waiting for it to start..."
  for _ in $(seq 90); do
    agent '{"execute":"guest-ping"}' >/dev/null && [[ -n "$(address)" ]] && break
    sleep 1
  done
  if [[ ! -f "$key" ]]; then
    mkdir -p "$(dirname "$key")"
    ssh-keygen -q -t ed25519 -N "" -C meshmux-vm -f "$key"
  fi
  agent "$(jq -nc --arg key "$(cat "$key.pub")" \
    '{execute: "guest-ssh-add-authorized-keys", arguments: {username: "mesh", keys: [$key]}}')" >/dev/null
  echo "$name is running at $(address). Open it in virt-manager, or: $0 ssh"
}

case "${1:-}" in
  create) create ;;
  recreate) delete; create ;;
  delete) delete ;;
  ssh)
    shift
    # The machine is remade often, so its host key means nothing.
    exec ssh -i "$key" -o IdentitiesOnly=yes -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
      -o LogLevel=ERROR "mesh@$(address)" "$@"
    ;;
  *) echo "usage: $0 create|recreate|ssh [CMD]|delete" >&2; exit 1 ;;
esac
