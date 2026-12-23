#!/usr/bin/env bash
# Turns this Linux machine into an rdt-anywhere agent. Made by the RDT server for one use, valid for 15 minutes.
set -euo pipefail

master='@MASTER@'
pin='@PIN@'
secret='@SECRET@'
code='@CODE@'
image='@IMAGE@'
join_options=(@OPTIONS@)

step() { printf '\n[%s/5] %s\n' "$1" "$2"; }
fail() {
  printf '\nNot installed: %s\n' "$1" >&2
  exit 1
}
from_master() { curl -fsSk --pinnedpubkey "$pin" -o "$2" "https://$master/install/$secret/$1"; }

# The program as it is in the image of the project, for the kind of this machine.
from_image() {
  local folder=$1 layer
  skopeo copy --quiet "docker://$image" "dir:$folder/image" || return 1
  for layer in "$folder"/image/*; do
    if tar -tf "$layer" 2>/dev/null | grep -qx 'usr/local/bin/rdt'; then
      tar -xf "$layer" -C "$folder" usr/local/bin/rdt
      mv "$folder/usr/local/bin/rdt" "$folder/rdt"
      return 0
    fi
  done
  return 1
}

# The program of a release, checked against its list of checksums.
from_release() {
  local folder=$1 name=rdt-linux-$2 file
  for file in "$name" SHA256SUMS; do
    curl -fsSL --proto-redir '=https' -o "$folder/$file" "$image/$file" || return 1
  done
  (cd "$folder" && grep "  $name\$" SHA256SUMS | sha256sum --check --quiet -) || return 1
  mv "$folder/$name" "$folder/rdt"
}

install_packages() {
  DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends "$@" >/dev/null
}

main() {
  step 1 'Checking this machine'
  [ "$(id -u)" = 0 ] || fail 'run it with sudo'
  [ -d /run/systemd/system ] || fail 'it needs a Linux system with systemd'
  command -v apt-get >/dev/null || fail 'it needs Debian or Ubuntu'
  local machine
  case $(uname -m) in
    x86_64) machine=x64 ;;
    aarch64) machine=arm64 ;;
    *) fail "there is no agent for $(uname -m)" ;;
  esac

  step 2 'Installing Samba, Kea and wimtools'
  apt-get update -qq
  install_packages samba kea-dhcp4-server wimtools iproute2 ca-certificates curl
  # With a TPM chip, the password the site may keep is bound to this machine.
  if [ -e /dev/tpmrm0 ]; then
    install_packages tpm2-tools || echo 'The TPM tools are not available. The key stays on the disk.'
  fi

  step 3 'Getting the rdt program'
  # Not local: the trap runs after this function ended.
  folder=$(mktemp -d)
  trap 'rm -rf "$folder"' EXIT
  if from_master "$machine" "$folder/rdt" 2>/dev/null; then
    echo 'From the RDT server.'
  else
    echo "From $image."
    case $image in
      https://*) from_release "$folder" "$machine" ;;
      *) install_packages skopeo && from_image "$folder" ;;
    esac || fail "the program could not be loaded from $image"
  fi
  chmod 0755 "$folder/rdt"
  # Not grep -q: it would stop reading, and the program would fail while it writes the rest.
  "$folder/rdt" --help | grep 'rdt agent run' >/dev/null ||
    fail 'this rdt program does not contain rdt-anywhere. Put a newer one on the RDT server, see docs/sites.md'
  install -m 0755 "$folder/rdt" /usr/local/bin/rdt

  step 4 "Joining $master"
  # An older agent on this machine must let go of its files first.
  systemctl stop rdt-anywhere 2>/dev/null || true
  /usr/local/bin/rdt agent join --master "$master" --code "$code" --force "${join_options[@]}"

  step 5 'Starting rdt-anywhere'
  /usr/local/bin/rdt service install agent
  sleep 5
  systemctl is-active --quiet rdt-anywhere || {
    journalctl -u rdt-anywhere -n 20 --no-pager || true
    fail 'the agent does not stay up, see the lines above'
  }
  printf '\nDone. Now approve this agent on the page "Sites" of the RDT server.\n'
  echo 'After that, rules, scripts and boot files arrive. PCs can start once its boot image is current.'
}

# At the very end: a download that was cut runs nothing.
main
