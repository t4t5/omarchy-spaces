#!/bin/bash

# Packs a built `space` (and any sibling `space-session-*` provider binaries)
# into dist/ as install.sh downloads it:
#   scripts/package.sh target/release/space x86_64
#   scripts/package.sh target/release x86_64

set -euo pipefail

src=$(realpath "$1")
if [[ -d $src ]]; then
  bin_dir="$src"
  binary="$src/space"
else
  bin_dir=$(dirname "$src")
  binary="$src"
fi
arch=$2
cd "$(dirname "${BASH_SOURCE[0]}")/.."
version=$(sed -n 's/^  "version": "\([0-9][0-9.]*\)",$/\1/p' manifest.json)
out=${3:-dist}
mkdir -p "$out"
out=$(realpath "$out")

# With the licenses: of its code, and of the sounds built into it.
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
install -m755 "$binary" "$tmp/space"
files=(space LICENSE LICENSE-sounds)
shopt -s nullglob
for provider in "$bin_dir"/space-session-*; do
  [[ -f $provider && -x $provider ]] || continue
  name=$(basename "$provider")
  install -m755 "$provider" "$tmp/$name"
  files+=("$name")
done
shopt -u nullglob
cp LICENSE "$tmp/LICENSE"
cp assets/sounds/LICENSE "$tmp/LICENSE-sounds"

archive="space-$version-$arch-linux.tar.gz"
tar -czf "$out/$archive" -C "$tmp" "${files[@]}"
cd "$out"
sha256sum "$archive" >"$archive.sha256"
