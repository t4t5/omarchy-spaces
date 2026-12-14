#!/bin/bash

# Builds a session provider (`rex` or `herdr`) from this checkout with cargo
# and runs its daemon as a systemd user service: `just rex-install` or
# `just herdr-install`. Release installs get providers alongside `space` from
# `install.sh`.

set -euo pipefail

provider=${1:?usage: provider-install.sh <rex|herdr>}
case "$provider" in
  rex)
    title="Rex"
    server="Rex server"
    start_hint="Rex starts"
    ;;
  herdr)
    title="Herdr"
    server="herdr-core"
    start_hint="hc starts"
    ;;
  *)
    echo "Unknown provider: $provider" >&2
    exit 1
    ;;
esac

prog="space-$provider"
unit="$prog.service"

cd "$(dirname "${BASH_SOURCE[0]}")/.."
cargo install --path "sessions/$provider"
# Where cargo put it, beside `just install`'s `space`, rather than whichever
# binary comes first on PATH.
bin="${CARGO_HOME:-$HOME/.cargo}/bin/$prog"
unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
mkdir -p "$unit_dir"
sed "s|^ExecStart=.*$|ExecStart=$bin daemon|" "sessions/$provider/systemd/$unit" >"$unit_dir/$unit"
systemctl --user daemon-reload
systemctl --user enable "$unit"
systemctl --user restart "$unit"
echo "$unit: $(systemctl --user is-active "$unit" || true)"
if "$bin" ls >/dev/null 2>&1; then
  echo "$server: connected"
else
  echo "$server: not running yet ($prog daemon will connect automatically once $start_hint)"
fi
cat <<MSG

To use $title for new terminal windows, add this to ~/.config/omarchy-spaces/config.toml:

  [terminal]
  wrapper = ["space", "$provider", "shell"]
MSG
