#!/usr/bin/env bash
# Checks that the Container workflow of this project signed an image. Needs cosign 3.
# Usage: scripts/verify-signature.sh ghcr.io/arumes31/rdt:<tag>
set -euo pipefail
image=${1:?pass an image reference}
cosign verify "$image" \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-identity-regexp '^https://github\.com/arumes31/rdt/\.github/workflows/docker-publish\.yml@refs/(heads/main|tags/v[0-9]+\.[0-9]+\.[0-9]+)$' \
  >/dev/null
echo "$image is signed by the Container workflow of arumes31/rdt"
