#!/bin/bash

# Packs a built `space` or `space-rex` into dist/ as install.sh (or
# sessions/rex/install.sh) downloads it:
#   scripts/package.sh target/release/space x86_64
#   scripts/package.sh target/release/space-rex x86_64

set -euo pipefail

binary=$(realpath "$1")
name=$(basename "$binary")
arch=$2
case $name in
space | space-rex) ;;
*) echo "package.sh: packs space or space-rex, not $name" >&2 && exit 1 ;;
esac
cd "$(dirname "${BASH_SOURCE[0]}")/.."
version=$(sed -n 's/^  "version": "\([0-9][0-9.]*\)",$/\1/p' manifest.json)
out=${3:-dist}
mkdir -p "$out"
out=$(realpath "$out")

# With the licenses: of its code, and of the sounds built into `space`.
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
install -m755 "$binary" "$tmp/$name"
cp LICENSE "$tmp/LICENSE"
files=("$name" LICENSE)
if [[ $name == space ]]; then
  cp assets/sounds/LICENSE "$tmp/LICENSE-sounds"
  files+=(LICENSE-sounds)
fi

archive="$name-$version-$arch-linux.tar.gz"
tar -czf "$out/$archive" -C "$tmp" "${files[@]}"
cd "$out"
sha256sum "$archive" >"$archive.sha256"
