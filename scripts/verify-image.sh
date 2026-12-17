#!/usr/bin/env bash
# Run without registry credentials in CI so private packages fail this check.
set -euo pipefail
image=${1:?pass an image reference}
docker buildx imagetools inspect --raw "$image" |
  jq -e '[.manifests[].platform | select(.os=="linux") | .architecture] | sort == ["amd64","arm64"]'
docker pull "$image"
if [[ -n ${2:-} ]]; then
  revision=$(docker inspect --type image --format '{{ index .Config.Labels "org.opencontainers.image.revision" }}' "$image")
  test "$revision" = "$2"
fi
bash scripts/test-container.sh "$image"
