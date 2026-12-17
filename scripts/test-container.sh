#!/usr/bin/env bash
set -euo pipefail
RDT_TOKEN="$(openssl rand -hex 32)"
export RDT_TOKEN
id=$(docker run -d -e RDT_TOKEN -p 127.0.0.1::8080 "$1")
trap 'docker rm -f "$id" >/dev/null' EXIT
base="http://$(docker port "$id" 8080/tcp)"
curl --retry 8 --retry-connrefused -fsS "$base/" >/dev/null
test "$(curl -s -o /dev/null -w '%{http_code}' "$base/api/state?key=private-value")" = 401
curl -fsS -H "Authorization: Bearer $RDT_TOKEN" "$base/api/state" >/dev/null
docker stop "$id" >/dev/null
test "$(docker inspect -f '{{.State.ExitCode}}' "$id")" = 0
logs=$(docker logs "$id" 2>&1)
grep -q 'WARN GET /api/state 401' <<< "$logs"
grep -q 'INFO GET /api/state 200' <<< "$logs"
grep -q 'waiting for active requests' <<< "$logs"
if grep -F -e "$RDT_TOKEN" -e 'private-value' <<< "$logs"; then exit 1; fi
