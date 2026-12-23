#!/usr/bin/env bash
set -euo pipefail
tag=${1:?pass an existing vX.Y.Z tag}
if [[ ! $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo 'Expected a stable vX.Y.Z tag' >&2
  exit 1
fi
# Files to attach. gh publishes the release only after all of them are there.
assets=("${@:2}")

notes=$(mktemp)
trap 'rm -f "$notes"' EXIT
git show "refs/tags/$tag:CHANGELOG.md" |
  awk -v version="${tag#v}" '/^## /{show=($2=="["version"]");next} show' > "$notes"
grep -q '[^[:space:]]' "$notes" || { echo "Missing changelog for $tag" >&2; exit 1; }

# GitHub can accept a release and still return a server error. Never replace
# a published release or automatically publish an existing maintainer draft.
for delay in 0 5 15 30; do
  sleep "$delay"
  if state=$(gh release view "$tag" --json isDraft --jq .isDraft 2>/dev/null); then
    if [[ $state == false ]]; then
      echo "$tag is already published"
      exit 0
    fi
    echo "Review the existing draft for $tag" >&2
    exit 1
  fi
  if gh release create "$tag" "${assets[@]}" --verify-tag --title "RDT $tag" --notes-file "$notes" --generate-notes; then
    exit 0
  fi
done
sleep 10
test "$(gh release view "$tag" --json isDraft --jq .isDraft)" = false
