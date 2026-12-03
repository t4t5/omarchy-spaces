#!/bin/bash

# Packs a built `space` and `space-rex` into dist/ as install.sh downloads them:
#   scripts/package.sh target/release/space target/release/space-rex x86_64
#
# `space-rex`, the Rex session provider, comes with its systemd user unit, which
# nothing enables: whoever wants it runs `systemctl --user enable --now space-rex`.

set -euo pipefail

space=$(realpath "$1")
rex=$(realpath "$2")
arch=$3
cd "$(dirname "${BASH_SOURCE[0]}")/.."
version=$(sed -n 's/^  "version": "\([0-9][0-9.]*\)",$/\1/p' manifest.json)
out=${4:-dist}
mkdir -p "$out"
out=$(realpath "$out")

# With the licenses: of its code, and of the sounds built into it.
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
install -m755 "$space" "$tmp/space"
install -m755 "$rex" "$tmp/space-rex"
cp sessions/rex/systemd/space-rex.service "$tmp/space-rex.service"
cp LICENSE "$tmp/LICENSE"
cp assets/sounds/LICENSE "$tmp/LICENSE-sounds"

archive="space-$version-$arch-linux.tar.gz"
tar -czf "$out/$archive" -C "$tmp" space space-rex space-rex.service LICENSE LICENSE-sounds
cd "$out"
sha256sum "$archive" >"$archive.sha256"
