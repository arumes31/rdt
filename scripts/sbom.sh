#!/usr/bin/env bash
# Lists every Rust package of a Cargo.lock as CycloneDX. The lock file covers all systems and the tests,
# so the list can name a package that one of the programs does not contain.
# Usage: scripts/sbom.sh <Cargo.lock> <version> <out.cdx.json>
set -euo pipefail
folder=$(cd "$(dirname "$1")" && pwd)
version=$2
out=$3
raw=$(mktemp)
trap 'rm -f "$raw"' EXIT
docker run --rm -v "$folder:/src:ro" -w /src \
  aquasec/trivy@sha256:62b1e65e8869bc4b4c6aa4fa2b21595256c7c2f6018a9d9ad61caf87187c1969 \
  fs --quiet --format cyclonedx "$(basename "$1")" >"$raw"
jq --arg version "$version" \
  '.metadata.component += { type: "application", name: "rdt", version: $version }' "$raw" >"$out"
# An empty list would be signed as well.
jq -e '.bomFormat == "CycloneDX" and ([.components[] | select(.purl // "" | startswith("pkg:cargo/"))] | length > 50)' "$out" >/dev/null
echo "$out: $(jq '.components | length' "$out") components"
