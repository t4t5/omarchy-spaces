#!/bin/bash

# Installs `space-rex`, the Rex companion, from the GitHub release of the
# plugin's version into ~/.local/bin, beside `space`, and runs its daemon as a
# systemd user service. Nothing of it is downloaded until you run this.
#
#   (none)       install it, or bring it to the plugin's version
#   --update     only if this script installed the current binary and its
#                version differs from the plugin's: the plugin's install.sh
#                runs it, so it follows `space` from then on
#   --uninstall  stop the service and remove what this script installed
#
# It leaves your config alone: add `[terminal] command` yourself.

set -euo pipefail

fail() {
  echo "space-rex install.sh: $*" >&2
  exit 1
}

mode=install
case "$*" in
"") ;;
--update) mode=update ;;
--uninstall) mode=uninstall ;;
*) fail "usage: sessions/rex/install.sh [--update | --uninstall]" ;;
esac

rex_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
plugin_dir=$(cd "$rex_dir/../.." && pwd)
releases=${SPACES_RELEASES:-https://github.com/t4t5/omarchy-spaces/releases/download}
version=$(sed -n 's/^  "version": "\([0-9][0-9.]*\)",\?$/\1/p' "$plugin_dir/manifest.json")
[[ -n $version ]] || fail "no version in manifest.json"

bin="$HOME/.local/bin"
state="${XDG_STATE_HOME:-$HOME/.local/state}/omarchy-spaces"
# `<version> <sha256>` of the binary this script installed.
marker="$state/space-rex"
config="${XDG_CONFIG_HOME:-$HOME/.config}/omarchy-spaces/config.toml"
unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
unit=space-rex.service

sum() { sha256sum "$1" | awk '{print $1}'; }

# Whether the binary there is the one this script installed.
ours() {
  local _version sha
  [[ -f $marker && -x $bin/space-rex ]] || return 1
  read -r _version sha <"$marker" || return 1
  [[ $(sum "$bin/space-rex") == "$sha" ]]
}

has_systemd() { command -v systemctl >/dev/null && systemctl --user show-environment >/dev/null 2>&1; }

if [[ $mode == uninstall ]]; then
  if has_systemd; then
    systemctl --user disable --now "$unit" 2>/dev/null || true
  fi
  rm -f "$unit_dir/$unit"
  if has_systemd; then systemctl --user daemon-reload || true; fi
  if ours; then
    rm -f "$bin/space-rex"
  elif [[ -e $bin/space-rex ]]; then
    echo "Left $bin/space-rex, which this script didn't install"
  fi
  rm -f "$marker"
  echo "Removed space-rex and $unit"
  if grep -qs space-rex "$config"; then
    echo "Take the [terminal] command that runs space-rex out of $config, or new terminals warn that it's missing"
  fi
  exit
fi

if [[ $mode == update ]]; then
  ours || exit 0
  [[ $(awk '{print $1}' "$marker") != "$version" ]] || exit 0
fi

arch=$(uname -m)
case $arch in
x86_64 | aarch64) ;;
*) fail "there's no build for $arch: build it from source (just rex-install)" ;;
esac

if [[ -e $bin/space-rex ]] && ! ours && [[ $("$bin/space-rex" --version 2>/dev/null || true) != space-rex* ]]; then
  fail "$bin/space-rex is another program: move it first"
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
archive="space-rex-$version-$arch-linux.tar.gz"
for file in "$archive" "$archive.sha256"; do
  curl -fsSL --proto-redir =https -o "$tmp/$file" "$releases/v$version/$file" ||
    fail "can't download $file: is version $version released yet, with space-rex? Nothing was changed"
done
(cd "$tmp" && sha256sum --quiet --check "$archive.sha256") ||
  fail "$archive isn't what the release says it is. Nothing was changed"
tar -xzf "$tmp/$archive" -C "$tmp" space-rex

# In one step, so that nothing runs half of it.
install -Dm755 "$tmp/space-rex" "$bin/.space-rex.$$"
mv "$bin/.space-rex.$$" "$bin/space-rex"
mkdir -p "$state"
echo "$version $(sum "$bin/space-rex")" >"$marker.tmp.$$"
mv "$marker.tmp.$$" "$marker"
echo "Installed space-rex $version into $bin"

mkdir -p "$unit_dir"
cp "$rex_dir/systemd/$unit" "$unit_dir/$unit"
if ! has_systemd; then
  echo "space-rex install.sh: no systemd user session, so start \`space-rex daemon\` yourself" >&2
elif [[ $mode == update ]]; then
  systemctl --user daemon-reload
  # Only if it's running: one you stopped stays stopped.
  systemctl --user try-restart "$unit"
else
  systemctl --user daemon-reload
  systemctl --user enable --quiet "$unit"
  systemctl --user restart "$unit"
  echo "$unit: $(systemctl --user is-active "$unit" || true)"
fi

[[ $mode == install ]] || exit 0
if "$bin/space-rex" ls >/dev/null 2>&1; then
  echo "Rex server: connected"
else
  echo "Rex server: not running yet (the daemon connects once Rex starts)"
fi
if ! grep -qs space-rex "$config"; then
  cat <<EOF

To open your terminals in Rex, add this to $config:

  [terminal]
  command = ["space-rex", "shell"]

New terminals fall back to your \$SHELL whenever Rex is offline.
EOF
fi
