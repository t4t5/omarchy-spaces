#!/usr/bin/env bash
# Publishes each publishable crate whose version in its Cargo.toml isn't on
# crates.io yet, after asking. `just publish-crates` runs it.
set -euo pipefail

# Where crates.io's sparse index keeps a crate's versions.
index_path() {
  local n=${1,,}
  case ${#n} in
    1) echo "1/$n" ;;
    2) echo "2/$n" ;;
    3) echo "3/${n:0:1}/$n" ;;
    *) echo "${n:0:2}/${n:2:2}/$n" ;;
  esac
}

pending=()
while read -r name version; do
  response=$(curl -sS -w '\n%{http_code}' "https://index.crates.io/$(index_path "$name")")
  status=${response##*$'\n'}
  case $status in
    200) jq -r .vers <<<"${response%$'\n'*}" | grep -qxF "$version" && continue ;;
    404) ;; # Never published.
    *) echo "crates.io index answered $status for $name" >&2; exit 1 ;;
  esac
  echo "$name $version"
  pending+=(-p "$name")
done < <(cargo metadata --no-deps --format-version 1 --locked |
  jq -r '.packages[] | select(.publish == null or (.publish | index("crates-io"))) | "\(.name) \(.version)"')

if (( ${#pending[@]} == 0 )); then
  echo "Every crate's version is on crates.io already."
  exit 0
fi
read -rp "Publish these to crates.io? [y/N] " answer
[[ $answer == [yY] ]] || exit 1
# Cargo publishes them in dependency order.
cargo publish --locked "${pending[@]}"
