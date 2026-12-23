#!/usr/bin/env bash
# Completes the files of a release in <folder>, which holds the programs already: scripts, signatures,
# the list of packages and the checksums. Needs RDT_RELEASE_KEY to sign the programs for agents.
# Usage: scripts/release-assets.sh <tag> <folder>
set -euo pipefail
tag=${1:?pass an existing vX.Y.Z tag}
folder=${2:?pass the folder with the programs}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Agents compare the version inside of the program with the signed one.
version=$(git show "refs/tags/$tag:Cargo.toml" | sed -n 's/^version = "\(.*\)"$/\1/p')
if [[ $tag != "v$version" ]]; then
  echo "Cargo.toml has version $version, the tag is $tag" >&2
  exit 1
fi

programs=(rdt-linux-x64 rdt-linux-arm64)
for program in "${programs[@]}" rdt-windows-x64.exe; do
  test -s "$folder/$program"
done
chmod +x "$folder"/rdt-linux-*

if [[ -n ${RDT_RELEASE_KEY:-} ]]; then
  (umask 077 && printf '%s\n' "$RDT_RELEASE_KEY" >"$work/key")
  for program in "${programs[@]}"; do
    "$folder/rdt-linux-x64" program sign "$folder/$program" --key "$work/key" --release "$tag"
    # Fails when the public half of this key is not in the program: agents would refuse it.
    "$folder/rdt-linux-x64" program check "$folder/$program"
  done
  # The next steps run a program of somebody else. It gets a folder of its own as well.
  rm -f "$work/key"
  unset RDT_RELEASE_KEY
else
  echo "::warning::RDT_RELEASE_KEY is not set: agents that take only signed updates do not take this release"
fi

git archive --format=zip --prefix=rdt-powershell/ -o "$folder/rdt-powershell.zip" "refs/tags/$tag" \
  LICENSE powershell ':(exclude)powershell/*/tests'
mkdir "$work/packages"
git show "refs/tags/$tag:Cargo.lock" >"$work/packages/Cargo.lock"
bash scripts/sbom.sh "$work/packages/Cargo.lock" "$version" "$folder/rdt.cdx.json"
(
  cd "$folder"
  rm -f SHA256SUMS
  sha256sum -- * >"$work/SHA256SUMS"
  mv "$work/SHA256SUMS" .
  cat SHA256SUMS
)
