#!/usr/bin/env bash
# Runs a master and a site agent with the real Samba, Kea and wimlib, in networks of their own.
# Needs root and: samba smbclient kea-dhcp4-server wimtools curl jq iproute2 python3.
# Usage: sudo scripts/test-anywhere.sh <rdt>
set -euo pipefail

rdt=$(realpath "$1")
work=$(mktemp -d)
state=/var/lib/rdt-anywhere-test
pids=()

cleanup() {
  code=$?
  if ((code != 0)); then
    echo "=== FAILED ($code)"
    tail -n 40 "$work"/*.log 2>/dev/null || true
    curl -fsS -m 5 -H "Authorization: Bearer ${RDT_TOKEN:-}" http://127.0.0.1:18080/api/sites | jq '.sites' || true
    journalctl -k -n 200 --no-pager | grep -i apparmor | tail -n 8 || true
  fi
  for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
  sleep 1
  pkill -f "$state" 2>/dev/null || true
  pkill -f rdt-anywhere/kea-dhcp4.conf 2>/dev/null || true
  ip netns del rdt-site 2>/dev/null || true
  ip netns del rdt-pc 2>/dev/null || true
  ip link del rdt-wan 2>/dev/null || true
  rm -rf "$work" "$state" /etc/kea/rdt-anywhere
  exit "$code"
}
trap cleanup EXIT

say() { echo "--- $*"; }
until_true() {
  local what=$1
  shift
  local end=$((SECONDS + 75))
  while ((SECONDS < end)); do
    if "$@" >"$work/last.txt" 2>&1; then return 0; fi
    sleep 0.5
  done
  echo "timeout: $what. The last answer:" >&2
  cat "$work/last.txt" >&2
  return 1
}
site() { ip netns exec rdt-site "$@"; }
pc() { ip netns exec rdt-pc "$@"; }

# The packages start servers of their own. An agent box turns them off as well.
systemctl disable --now smbd nmbd kea-dhcp4-server >/dev/null 2>&1 || true
rm -rf "$state"

say "networks: this machine is the master, rdt-site the agent, rdt-pc a computer behind it"
ip netns add rdt-site
ip netns add rdt-pc
ip link add rdt-wan type veth peer name wan0 netns rdt-site
ip link add lan0 netns rdt-site type veth peer name eth0 netns rdt-pc
ip addr add 10.99.0.1/24 dev rdt-wan
ip link set rdt-wan up
site ip link set lo up
site ip addr add 10.99.0.2/24 dev wan0
site ip link set wan0 up
site ip addr add 10.20.0.2/24 dev lan0
site ip link set lan0 up
pc ip link set lo up
pc ip addr add 10.20.0.50/24 dev eth0
pc ip link set eth0 up

cat >"$work/dhcp.py" <<'PY'
"""discover: ask as a UEFI PC would. serve: answer as a second DHCP server would."""
import socket
import struct
import sys

COOKIE = bytes([99, 130, 83, 99])


def options(data):
    found, at = {}, 240
    while at < len(data) and data[at] != 255:
        if data[at] == 0:
            at += 1
            continue
        found[data[at]] = data[at + 2:at + 2 + data[at + 1]]
        at += 2 + data[at + 1]
    return found


def open_socket(port):
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_BINDTODEVICE, b"eth0")
    sock.bind(("0.0.0.0", port))
    return sock


def discover():
    sock = open_socket(68)
    sock.settimeout(3)
    mac = bytes([2, 0, 0, 0, 0, 7])
    vendor = b"PXEClient:Arch:00007:UNDI:003016"
    packet = struct.pack("!BBBBIHH16x", 1, 1, 6, 0, 0x1234ABCD, 0, 0x8000) + mac.ljust(16, b"\0") + bytes(192) + COOKIE
    packet += bytes([53, 1, 1, 60, len(vendor)]) + vendor + bytes([93, 2, 0, 7, 97, 17, 0]) + bytes(range(16))
    packet += bytes([55, 6, 1, 3, 6, 43, 66, 67, 255])
    for _ in range(4):
        sock.sendto(packet, ("255.255.255.255", 67))
        try:
            while True:
                data = sock.recv(2048)
                if data[0] == 2 and data[4:8] == packet[4:8]:
                    address = socket.inet_ntoa(data[16:20])
                    name = data[108:236].split(b"\0")[0] or options(data).get(67, b"").rstrip(b"\0")
                    print(address, name.decode())
                    return 0
        except socket.timeout:
            pass
    print("no offer")
    return 1


def serve():
    sock = open_socket(67)
    while True:
        data = sock.recv(2048)
        if len(data) < 240 or data[0] != 1:
            continue
        reply = bytearray(data[:240])
        reply[0] = 2
        reply[16:20] = socket.inet_aton("10.20.0.60")
        reply += bytes([53, 1, 2, 54, 4]) + socket.inet_aton("10.20.0.50") + bytes([51, 4, 0, 0, 14, 16, 255])
        sock.sendto(bytes(reply), ("255.255.255.255", 68))


sys.exit(discover() if sys.argv[1] == "discover" else serve())
PY

say "a share with a boot image that carries the account of the main share"
share=$work/share
mkdir -p "$share/Control" "$share/Applications/Tool" "$share/Scripts" "$work/pxe/sources" "$work/image/Deploy/Scripts"
printf '[Settings]\r\nPriority=Default\r\n[Default]\r\nDeployRoot=\\\\main\\Deploy$\r\nUserID=main-reader\r\nUserPassword=Example-Main-1\r\n' >"$work/image/Deploy/Scripts/Bootstrap.ini"
cp "$work/image/Deploy/Scripts/Bootstrap.ini" "$share/Control/Bootstrap.ini"
printf '[Default]\r\nAdminPassword=Example-Admin-1\r\nDomainAdminPassword=Example-Domain-1\r\n' >"$share/Control/CustomSettings.ini"
printf 'start \\\\main\\Deploy$\\Applications\\Tool\\setup.exe\r\n' >"$share/Scripts/a.cmd"
head -c 5000000 /dev/urandom >"$share/Applications/Tool/setup.exe"
wimlib-imagex capture "$work/image" "$work/pxe/sources/boot.wim" "Boot" >/dev/null
echo manager >"$work/pxe/bootmgfw.efi"

export RDT_TOKEN=test-admin-token
RDT_SITES_BIND=10.99.0.1:18443 RDT_SITES_BOOT="$work/pxe" RDT_SITES_STATE="$work/master" \
  "$rdt" serve "$share" --bind 127.0.0.1:18080 >"$work/master.log" 2>&1 &
master=$!
pids+=("$master")
api() { curl -fsS -H "Authorization: Bearer $RDT_TOKEN" -H 'Content-Type: application/json' "http://127.0.0.1:18080/api/sites$1" "${@:2}"; }
indexed() { api "" | jq -e '.index.generation > 0'; }
until_true "the index" indexed

say "joining"
code=$(api "" -d '{"name":"Branch","settings":{"keepAdminPassword":true}}' | jq -r .code)
site "$rdt" agent join --master 10.99.0.1:18443 --code "$code" --state "$state" --dhcp-range 10.20.0.100-10.20.0.199 --interface lan0
api "/$(api "" | jq -r '.sites[0].id')/approve" -X POST
grep -q '^RDT_AGENT_DHCP_RANGE=10.20.0.100-10.20.0.199' /etc/rdt/anywhere.env
start_agent() {
  set -a
  # shellcheck disable=SC1091
  . /etc/rdt/anywhere.env
  set +a
  ip netns exec rdt-site "$rdt" agent run --state "$state" >>"$work/agent.log" 2>&1 &
  agent=$!
  pids+=("$agent")
}
start_agent

say "TFTP hands out the boot image, with the agent's own account in it"
fetch_boot() { pc curl -fsS -o "$work/boot.wim" tftp://10.20.0.2/sources/boot.wim; }
until_true "the boot image" fetch_boot
wimlib-imagex extract "$work/boot.wim" 1 /Deploy/Scripts/Bootstrap.ini --to-stdout >"$work/Bootstrap.ini"
grep -q 'DeployRoot=\\\\10.20.0.2\\Deploy\$' "$work/Bootstrap.ini"
grep -q 'UserID=rdt-site' "$work/Bootstrap.ini"
if grep -q 'Example\|main-reader' "$work/Bootstrap.ini"; then echo "the main account is still in the image"; exit 1; fi
wimlib-imagex verify "$work/boot.wim" >/dev/null
password=$(sed -n 's/^UserPassword=//p' "$work/Bootstrap.ini" | tr -d '\r')

say "Kea assigns an address and names the boot file"
offered() { pc python3 "$work/dhcp.py" discover | tee /dev/stderr | grep -E '^10\.20\.0\.1[0-9][0-9] bootmgfw\.efi$'; }
until_true "an address" offered
offered

say "one PC gets the boot manager of the other CA"
printf '02:00:00:00:00:07=2023\n' >"$work/pxe/loader.conf"
echo newer >"$work/pxe/bootmgfw-2023.efi"
other_manager() { pc python3 "$work/dhcp.py" discover | tee /dev/stderr | grep -E '^10\.20\.0\.1[0-9][0-9] bootmgfw-2023\.efi$'; }
# The master looks every minute, the agent asks every minute, and Kea starts again.
until_true "the new boot files" pc curl -fsS -o /dev/null tftp://10.20.0.2/bootmgfw-2023.efi ||
  until_true "the new boot files, once more" pc curl -fsS -o /dev/null tftp://10.20.0.2/bootmgfw-2023.efi
until_true "the other boot manager" other_manager

say "the share is encrypted, read-only and needs the account"
smb() { pc smbclient '//10.20.0.2/Deploy$' -m SMB3 -U "rdt-site%$password" --client-protection="$1" -c "$2"; }
listed() { smb encrypt 'ls Scripts\a.cmd'; }
until_true "the share" listed
smb encrypt "get Scripts\\a.cmd $work/a.cmd"
smb encrypt "ls .rdt-agent\\*"
smb encrypt "get .rdt-agent\\client.json $work/client.json"
grep -q '\\\\10.20.0.2\\Deploy\$\\Applications\\Tool' "$work/a.cmd"
if smb encrypt "put $work/a.cmd Scripts\\b.cmd" >/dev/null 2>&1; then echo "the share can be written"; exit 1; fi
# Even a client that does not ask for it gets an encrypted session, and one that cannot do it gets none.
(echo ls; sleep 4) | pc smbclient '//10.20.0.2/Deploy$' -m SMB3 -U "rdt-site%$password" --client-protection=off >/dev/null 2>&1 &
sleep 2
smbstatus "--configfile=$state/private/samba/smb.conf" --processes | tee /dev/stderr | grep -q 'AES-'
wait $!
if pc smbclient '//10.20.0.2/Deploy$' -m SMB2_10 -U "rdt-site%$password" -c ls >/dev/null 2>&1; then echo "an old protocol works"; exit 1; fi
if pc smbclient '//10.20.0.2/Deploy$' -m SMB3 -N -c ls >/dev/null 2>&1; then echo "the share is open"; exit 1; fi

say "a computer gets its build data"
key=$(jq -r .key "$work/client.json")
port=$(jq -r .port "$work/client.json")
# The engine compares the certificate with the fingerprint. curl cannot.
local_api() { pc curl -fsSk -H "Authorization: Bearer $key" "https://10.20.0.2:$port$1" "${@:2}"; }
local_api /prepare -d '{"deployment":"RUN","computer":"PC-1","paths":["Applications\\Tool"]}' >/dev/null
ready() { local_api '/prepare?deployment=RUN' | jq -e '.state == "ready"'; }
until_true "the build data" ready
smb encrypt "get Applications\\Tool\\setup.exe $work/setup.exe" >/dev/null
cmp "$work/setup.exe" "$share/Applications/Tool/setup.exe"

say "one password is kept, and only encrypted"
until_true "the kept password" test -s "$state/private/admin.cred"
if grep -rq 'Example-' "$state"; then echo "a password is in plain text:"; grep -rl 'Example-' "$state"; exit 1; fi
if sudo -u nobody ls "$state/private" >/dev/null 2>&1; then echo "others can look into the private folder"; exit 1; fi
healthy() { api "" | jq -e '.sites[0] | .online and (.status.problems | length == 0) and .status.dhcp == "assigns addresses"'; }
until_true "a healthy report" healthy

say "without the master"
kill "$master"
wait "$master" 2>/dev/null || true
local_api /secrets -d '{"deployment":"RUN2"}' >"$work/secrets.json"
jq -e '.offline and (.secrets | length == 1) and .secrets[0].value == "Example-Admin-1"' "$work/secrets.json" >/dev/null

say "another DHCP server in the network: the agent only adds the boot information"
kill -INT "$agent"
wait "$agent" 2>/dev/null || true
pc python3 "$work/dhcp.py" serve &
pids+=("$!")
start_agent
no_kea() { ! pgrep -f rdt-anywhere/kea-dhcp4.conf; }
until_true "Kea to stay off" no_kea
sleep 12
no_kea
site ss -lunp | grep -q ':4011 '

echo "=== all passed"
