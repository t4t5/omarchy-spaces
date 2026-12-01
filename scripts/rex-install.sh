#!/bin/bash

# Builds `space-rex` from this checkout with cargo and runs its daemon as a
# systemd user service: `just rex-install`. Release installs get `space-rex`
# alongside `space` from `install.sh`.

set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
cargo install --path sessions/rex
# Where cargo put it, beside `just install`'s `space`, rather than whichever
# `space-rex` comes first on PATH.
bin="${CARGO_HOME:-$HOME/.cargo}/bin/space-rex"
unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
mkdir -p "$unit_dir"
sed "s|^ExecStart=.*$|ExecStart=$bin daemon|" sessions/rex/systemd/space-rex.service >"$unit_dir/space-rex.service"
systemctl --user daemon-reload
systemctl --user enable space-rex.service
systemctl --user restart space-rex.service
echo "space-rex.service: $(systemctl --user is-active space-rex.service || true)"
if "$bin" ls >/dev/null 2>&1; then
  echo "Rex server: connected"
else
  echo "Rex server: not running yet (space-rex daemon will connect automatically once Rex starts)"
fi
cat <<'MSG'

To use Rex from your normal `space` keybindings and the bar/sidebar `+` buttons
(no bindings.lua changes needed), add this to ~/.config/omarchy-spaces/config.toml:

  [terminal]
  command = ["space-rex", "shell"]

It falls back to your $SHELL whenever Rex is offline.
MSG
