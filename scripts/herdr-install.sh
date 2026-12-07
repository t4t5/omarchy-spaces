#!/bin/bash

# Builds `space-herdr` from this checkout with cargo and runs its daemon as a
# systemd user service: `just herdr-install`.

set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
cargo install --path sessions/herdr
# Where cargo put it, beside `just install`'s `space`, rather than whichever
# `space-herdr` comes first on PATH.
bin="${CARGO_HOME:-$HOME/.cargo}/bin/space-herdr"
unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
mkdir -p "$unit_dir"
sed "s|^ExecStart=.*$|ExecStart=$bin daemon|" sessions/herdr/systemd/space-herdr.service >"$unit_dir/space-herdr.service"
systemctl --user daemon-reload
systemctl --user enable space-herdr.service
systemctl --user restart space-herdr.service
echo "space-herdr.service: $(systemctl --user is-active space-herdr.service || true)"
if "$bin" ls >/dev/null 2>&1; then
  echo "herdr-core: connected"
else
  echo "herdr-core: not running yet (space-herdr daemon will connect automatically once hc starts)"
fi
cat <<'MSG'

To use Herdr for new terminal windows, add this to ~/.config/omarchy-spaces/config.toml:

  [terminal]
  wrapper = ["space", "herdr", "shell"]
MSG
