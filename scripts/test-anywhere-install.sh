#!/usr/bin/env bash
# Installs a site agent on this machine with the command of the page "Sites", from a master beside it.
# It changes the machine: only for throwaway systems with systemd, such as CI.
# Usage: sudo scripts/test-anywhere-install.sh <rdt>
set -euo pipefail

rdt=$(realpath "$1")
work=$(mktemp -d)
cleanup() {
  code=$?
  if ((code != 0)); then
    echo "=== FAILED ($code)"
    tail -n 40 "$work/master.log" || true
    journalctl -u rdt-anywhere -n 40 --no-pager || true
  fi
  systemctl disable --now rdt-anywhere >/dev/null 2>&1 || true
  kill "$master" 2>/dev/null || true
  rm -rf "$work"
  exit "$code"
}
master=
trap cleanup EXIT

mkdir -p "$work/share/Control" "$work/pxe/sources" "$work/image/Deploy/Scripts" "$work/programs"
printf '[Default]\r\n' >"$work/share/Control/CustomSettings.ini"
cp "$work/share/Control/CustomSettings.ini" "$work/image/Deploy/Scripts/Bootstrap.ini"
wimlib-imagex capture "$work/image" "$work/pxe/sources/boot.wim" Boot >/dev/null
echo manager >"$work/pxe/bootmgfw.efi"
cp "$rdt" "$work/programs/rdt-linux-x64"
cp "$rdt" "$work/programs/rdt-linux-arm64"

export RDT_TOKEN=test-admin-token
RDT_SITES_BIND=127.0.0.1:18443 RDT_SITES_BOOT="$work/pxe" RDT_SITES_STATE="$work/master" \
  RDT_SITES_PROGRAMS="$work/programs" "$rdt" serve "$work/share" --bind 127.0.0.1:18080 >"$work/master.log" 2>&1 &
master=$!
api() { curl -fsS -H "Authorization: Bearer $RDT_TOKEN" -H 'Content-Type: application/json' "http://127.0.0.1:18080/api/sites$1" "${@:2}"; }
wait_for() {
  for _ in $(seq 1 120); do
    if api "" 2>/dev/null | jq -e "$1" >/dev/null; then return 0; fi
    sleep 1
  done
  echo "timeout: $1"
  api "" | jq .
  return 1
}
wait_for '.index.generation > 0'

command=$(api "" -d '{"name":"Branch","install":{"dhcp":"proxy"}}' | jq -r .install)
echo "--- another certificate is refused"
if curl -fsSk --pinnedpubkey 'sha256//AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=' "$(grep -o 'https://[^ ]*' <<<"$command")" >/dev/null 2>&1; then
  echo "curl accepted a wrong certificate"
  exit 1
fi

echo "--- the program can also come from the image of the project"
curl -fsSk "$(grep -o 'https://[^ ]*' <<<"$command")" >"$work/install.sh"
apt-get install -y -qq --no-install-recommends skopeo >/dev/null
sed '$d' "$work/install.sh" >"$work/functions.sh"
(
  # shellcheck disable=SC1091
  . "$work/functions.sh"
  mkdir "$work/from-image"
  from_image "$work/from-image"
)
"$work/from-image/rdt" --help >/dev/null

echo "--- the command of the page"
bash -c "$command"
systemctl is-enabled rdt-anywhere
wait_for '.sites[0].online and (.sites[0].approved | not) and .sites[0].status.generation == 0'
echo "--- approved"
api "/$(api "" | jq -r '.sites[0].id')/approve" -X POST
grep -q '^RDT_AGENT_DHCP=proxy' /etc/rdt/anywhere.env
wait_for '.sites[0].online and (.sites[0].status.problems | length == 0) and .sites[0].status.bootImage == .bootImage and (.sites[0].status.dhcp | startswith("adds the boot information"))'
if curl -fsSk "$(grep -o 'https://[^ ]*' <<<"$command")" >/dev/null 2>&1; then
  echo "the code works twice"
  exit 1
fi
echo "=== installed and online"
