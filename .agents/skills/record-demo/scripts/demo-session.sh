#!/usr/bin/env bash
# Runs a demo scenario script inside a completely isolated headless Hyprland
# session with Omarchy Spaces loaded, without touching the user's real spaces,
# windows, shell.json, or config.toml.
#
# Usage:
#   demo-session.sh <scenario.sh> [--shell-json FILE] [--config-toml FILE] [--mode WxH@Hz] [--scale N] [--log-dir DIR]

set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
REPO=$(cd "$SCRIPT_DIR/../../../.." && pwd)

SCENARIO=""
SHELL_JSON=""
CONFIG_TOML=""
MODE="2560x1440@60"
SCALE="2"
LOG_DIR="/tmp/sp-logs"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --shell-json) SHELL_JSON="$2"; shift 2 ;;
    --config-toml) CONFIG_TOML="$2"; shift 2 ;;
    --mode) MODE="$2"; shift 2 ;;
    --scale) SCALE="$2"; shift 2 ;;
    --log-dir) LOG_DIR="$2"; shift 2 ;;
    -h|--help)
      sed -n '2,8p' "$0"
      exit 0
      ;;
    *)
      if [[ -z "$SCENARIO" ]]; then
        SCENARIO="$1"
        shift
      else
        echo "Unknown argument: $1" >&2
        exit 1
      fi
      ;;
  esac
done

[[ -n "$SCENARIO" && -f "$SCENARIO" ]] || { echo "Scenario script required: $0 <scenario.sh>" >&2; exit 1; }

REAL_HOME="$HOME"
REAL_RT="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
HOST_WL=$(ls -t "$REAL_RT"/wayland-[0-9]* 2>/dev/null | grep -v '\.lock$' | head -n1 || true)
[[ -n "$HOST_WL" ]] || { echo "No host Wayland socket found in $REAL_RT" >&2; exit 1; }

# Keep DEMO_RT short: Quickshell IPC sockets hit Linux's 108-byte sun_path limit.
DEMO_HOME="/tmp/sp-home"
DEMO_RT="/tmp/sp-rt"
DEMO_BIN="/tmp/sp-bin"
rm -rf "$DEMO_HOME" "$DEMO_RT" "$DEMO_BIN"
mkdir -p "$DEMO_HOME/.config/omarchy/plugins" \
         "$DEMO_HOME/.config/omarchy/bar/modules" \
         "$DEMO_HOME/.config/omarchy-spaces" \
         "$DEMO_HOME/.config/hypr" \
         "$DEMO_HOME/.local/state/omarchy-spaces" \
         "$DEMO_HOME/.local/share" \
         "$DEMO_RT" \
         "$DEMO_BIN" \
         "$LOG_DIR"
chmod 700 "$DEMO_RT"

# Intercept uwsm-app so `space new` / `space terminal` launch inside the nested
# Hyprland instead of delegating to the host systemd user session.
cat > "$DEMO_BIN/uwsm-app" <<'SH'
#!/usr/bin/env bash
while [[ $# -gt 0 ]]; do
  case "$1" in
    --) shift; break ;;
    -*) shift ;;
    *) break ;;
  esac
done
exec "$@"
SH
chmod +x "$DEMO_BIN/uwsm-app"

DEMO_PATH="$DEMO_BIN:$REAL_HOME/.local/bin:$PATH"

# Symlink read-only theme, font, terminal, and icon configs from the real HOME.
[[ -e "$REAL_HOME/.local/state/omarchy" ]] && ln -s "$REAL_HOME/.local/state/omarchy" "$DEMO_HOME/.local/state/omarchy"
[[ -e "$REAL_HOME/.local/bin" ]] && ln -s "$REAL_HOME/.local/bin" "$DEMO_HOME/.local/bin"
for cfg in fontconfig ghostty kitty alacritty foot gtk-3.0 gtk-4.0 qt6ct nvim xdg-terminals.list hyprland-xdg-terminals.list; do
  [[ -e "$REAL_HOME/.config/$cfg" ]] && ln -s "$REAL_HOME/.config/$cfg" "$DEMO_HOME/.config/$cfg"
done
for shdir in applications icons fonts nvim; do
  [[ -e "$REAL_HOME/.local/share/$shdir" ]] && ln -s "$REAL_HOME/.local/share/$shdir" "$DEMO_HOME/.local/share/$shdir"
done

# Link this checkout as the plugin and make bundled example QML modules available.
ln -s "$REPO" "$DEMO_HOME/.config/omarchy/plugins/com.t4t5.spaces"
ln -s "$REPO/hypr/omarchy-spaces.lua" "$DEMO_HOME/.config/hypr/omarchy-spaces.lua"
[[ -e "$REAL_HOME/.config/hypr/looknfeel.lua" ]] && ln -s "$REAL_HOME/.config/hypr/looknfeel.lua" "$DEMO_HOME/.config/hypr/looknfeel.lua"
[[ -f "$REPO/examples/tab-icons/tab-icons.qml" ]] && cp "$REPO/examples/tab-icons/tab-icons.qml" "$DEMO_HOME/.config/omarchy/bar/modules/tab-icons.qml"
[[ -f "$REPO/examples/space-git/space-git.qml" ]] && cp "$REPO/examples/space-git/space-git.qml" "$DEMO_HOME/.config/omarchy/bar/modules/space-git.qml"

if [[ -n "$SHELL_JSON" ]]; then
  cp "$SHELL_JSON" "$DEMO_HOME/.config/omarchy/shell.json"
else
  cat > "$DEMO_HOME/.config/omarchy/shell.json" <<'JSON'
{
  "version": 1,
  "bar": {
    "position": "top",
    "transparent": false,
    "centerAnchor": "omarchy.clock",
    "layout": {
      "left": [
        { "id": "com.t4t5.spaces" }
      ],
      "centerBegin": [],
      "center": [
        { "id": "omarchy.clock", "format": "ddd d MMM HH:mm" }
      ],
      "centerEnd": [],
      "right": [
        { "id": "omarchy.network" },
        { "id": "omarchy.audio" }
      ],
      "tray": []
    }
  },
  "dock": { "visibility": "hidden" },
  "idle": { "lock": 0, "screensaver": 0 },
  "plugins": []
}
JSON
fi

if [[ -n "$CONFIG_TOML" ]]; then
  cp "$CONFIG_TOML" "$DEMO_HOME/.config/omarchy-spaces/config.toml"
else
  cat > "$DEMO_HOME/.config/omarchy-spaces/config.toml" <<'TOML'
[restore]
enabled = false

[sounds]
enabled = false
TOML
fi

cat > "$DEMO_HOME/.config/hypr/hyprland.lua" <<LUA
dofile((os.getenv("OMARCHY_PATH") or "/usr/share/omarchy") .. "/default/hypr/bootstrap.lua")
omarchy_preinstalled_bindings = false
omarchy_default_gestures = false
omarchy_monitor_panel_settings = false
require("default.hypr.omarchy")
pcall(require, "hypr.looknfeel")

hl.config({
  misc = {
    disable_watchdog_warning = true,
    disable_hyprland_logo = true,
    disable_splash_rendering = true,
  },
  cursor = {
    inactive_timeout = 1,
  },
})

hl.monitor({ output = "HEADLESS-1", mode = "$MODE", position = "0x0", scale = $SCALE })
hl.monitor({ output = "WAYLAND-1", disabled = true })

if package.searchpath("hypr.omarchy-spaces", package.path) then
  local spaces = require("hypr.omarchy-spaces")
  spaces.bind_tab_keys()
end
LUA

# Write helper library that scenarios can source via `source "$DEMO_HELPERS"`.
DEMO_HELPERS="$DEMO_HOME/helpers.sh"
cat > "$DEMO_HELPERS" <<'SH'
wait_win() {
  local sp="$1" want="$2"
  for _ in $(seq 40); do
    local cnt
    cnt=$(space ls --json | jq -r --arg s "$sp" '.spaces[] | select(.id == $s) | (.windows | length)')
    [[ "${cnt:-0}" -ge "$want" ]] && return 0
    sleep 0.2
  done
  echo "Timed out waiting for $want windows in $sp" >&2
  hyprctl clients >&2
  return 1
}

grab_shot() {
  local out="$1"
  local crop="${2:-1440:810:0:0}"
  local raw="${out%.png}.raw.png"
  grim -o HEADLESS-1 "$raw"
  if [[ "$crop" == "full" ]]; then
    mv -f "$raw" "$out"
  else
    ffmpeg -y -i "$raw" -vf "crop=$crop" "$out" >/dev/null 2>&1
    rm -f "$raw"
  fi
}

rec_start() {
  local raw="$1"
  rm -f "$raw"
  wf-recorder -o HEADLESS-1 -c libx264 -p crf=18 -p preset=veryfast -x yuv420p -f "$raw" >"$LOG_DIR/rec.log" 2>&1 &
  REC_PID=$!
}

rec_stop() {
  local raw="$1"
  local out="$2"
  local crop="${3:-1440:810:0:0}"
  if [[ -n "${REC_PID:-}" ]]; then
    kill -INT "$REC_PID" 2>/dev/null || true
    wait "$REC_PID" 2>/dev/null || true
    REC_PID=""
  fi
  if [[ "$crop" == "full" ]]; then
    ffmpeg -y -i "$raw" -c:v libx264 -crf 19 -preset slow -pix_fmt yuv420p -movflags +faststart "$out" >"$LOG_DIR/ffmpeg.log" 2>&1
  else
    ffmpeg -y -i "$raw" -vf "crop=$crop" -c:v libx264 -crf 19 -preset slow -pix_fmt yuv420p -movflags +faststart "$out" >"$LOG_DIR/ffmpeg.log" 2>&1
  fi
}
SH

cleanup() {
  [[ -n "${QS_PID:-}" ]] && kill "$QS_PID" 2>/dev/null || true
  [[ -n "${HYPR_PID:-}" ]] && kill "$HYPR_PID" 2>/dev/null || true
  wait 2>/dev/null || true
}
trap cleanup EXIT

env -i \
  HOME="$DEMO_HOME" \
  USER="$USER" \
  SHELL="/bin/bash" \
  TERM="xterm-256color" \
  COLORTERM="truecolor" \
  PATH="$DEMO_PATH" \
  OMARCHY_PATH="${OMARCHY_PATH:-/usr/share/omarchy}" \
  XDG_CONFIG_HOME="$DEMO_HOME/.config" \
  XDG_STATE_HOME="$DEMO_HOME/.local/state" \
  XDG_DATA_HOME="$DEMO_HOME/.local/share" \
  XDG_RUNTIME_DIR="$DEMO_RT" \
  WAYLAND_DISPLAY="$HOST_WL" \
  Hyprland -c "$DEMO_HOME/.config/hypr/hyprland.lua" >"$LOG_DIR/hypr.log" 2>&1 &
HYPR_PID=$!

NESTED_WL=""
NESTED_HIS=""
for _ in $(seq 50); do
  NESTED_WL=$(ls "$DEMO_RT"/wayland-[0-9]* 2>/dev/null | grep -v '\.lock$' | head -n1 || true)
  NESTED_HIS=$(ls "$DEMO_RT/hypr" 2>/dev/null | head -n1 || true)
  [[ -n "$NESTED_WL" && -n "$NESTED_HIS" ]] && break
  sleep 0.2
done
[[ -n "$NESTED_WL" && -n "$NESTED_HIS" ]] || { echo "Nested Hyprland failed to start" >&2; tail -n 20 "$LOG_DIR/hypr.log" >&2; exit 1; }
NESTED_WL=$(basename "$NESTED_WL")

export HOME="$DEMO_HOME"
export SHELL="/bin/bash"
export TERM="xterm-256color"
export COLORTERM="truecolor"
export PATH="$DEMO_PATH"
export XDG_CONFIG_HOME="$DEMO_HOME/.config"
export XDG_STATE_HOME="$DEMO_HOME/.local/state"
export XDG_DATA_HOME="$DEMO_HOME/.local/share"
export XDG_RUNTIME_DIR="$DEMO_RT"
export WAYLAND_DISPLAY="$NESTED_WL"
export HYPRLAND_INSTANCE_SIGNATURE="$NESTED_HIS"
export OMARCHY_PATH="${OMARCHY_PATH:-/usr/share/omarchy}"
export DEMO_HOME DEMO_RT DEMO_HELPERS REPO LOG_DIR

hyprctl output create headless HEADLESS-1 >/dev/null
sleep 0.5
hyprctl dispatch focusmonitor HEADLESS-1 >/dev/null || true

# default.hypr.omarchy starts omarchy-shell via exec-once; wait for it first
# so we never spawn a duplicate bar.
SHELL_UP=0
for _ in $(seq 16); do
  if omarchy-shell -q shell ping >/dev/null 2>&1; then
    SHELL_UP=1
    break
  fi
  sleep 0.25
done
if [[ "$SHELL_UP" -eq 0 ]]; then
  STARTUP_BG=$(readlink -f "$DEMO_HOME/.local/state/omarchy/current/background" 2>/dev/null || true)
  OMARCHY_STARTUP_BACKGROUND="$STARTUP_BG" \
    QS_DISABLE_FILE_WATCHER=1 QS_NO_RELOAD_POPUP=1 QS_DISABLE_CRASH_HANDLER=1 \
    quickshell -p "$OMARCHY_PATH/shell" >"$LOG_DIR/qs.log" 2>&1 &
  QS_PID=$!
  for _ in $(seq 60); do
    omarchy-shell -q shell ping >/dev/null 2>&1 && break
    sleep 0.25
  done
fi
sleep 1.5

bash "$SCENARIO"
