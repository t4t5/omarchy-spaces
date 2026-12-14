#!/usr/bin/env bash
# Runs a demo scenario script inside a completely isolated headless Hyprland
# session with Omarchy Spaces loaded, without touching the user's real spaces,
# windows, shell.json, or config.toml.
#
# Usage:
#   demo-session.sh <scenario.sh> [--shell-json FILE] [--config-toml FILE] [--mode WxH@Hz] [--scale N] [--cursor] [--wallpaper FILE] [--log-dir DIR]

set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
REPO=$(cd "$SCRIPT_DIR/../../../.." && pwd)

SCENARIO=""
SHELL_JSON=""
CONFIG_TOML=""
MODE="1440x810@60"
SCALE="2"
SHOW_CURSOR=0
WALLPAPER=""
LOG_DIR="/tmp/sp-logs"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --shell-json) SHELL_JSON="$2"; shift 2 ;;
    --config-toml) CONFIG_TOML="$2"; shift 2 ;;
    --mode) MODE="$2"; shift 2 ;;
    --scale) SCALE="$2"; shift 2 ;;
    --cursor) SHOW_CURSOR=1; shift ;;
    --wallpaper) WALLPAPER="$2"; shift 2 ;;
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
         "$DEMO_HOME/.local/state/omarchy/current" \
         "$DEMO_HOME/.local/state/omarchy-spaces" \
         "$DEMO_HOME/.local/share" \
         "$DEMO_RT/omarchy-spaces/groups" \
         "$DEMO_RT/omarchy-spaces/providers" \
         "$DEMO_BIN" \
         "$LOG_DIR"
chmod 700 "$DEMO_RT"

# Symlink current theme colors, but use a plain solid wallpaper matching the
# theme background by default so no logo watermark bleeds through windows.
[[ -e "$REAL_HOME/.local/state/omarchy/current/theme" ]] && \
  ln -s "$REAL_HOME/.local/state/omarchy/current/theme" "$DEMO_HOME/.local/state/omarchy/current/theme"

if [[ -n "$WALLPAPER" ]]; then
  DEMO_BG=$(readlink -f "$WALLPAPER")
else
  DEMO_BG="$DEMO_HOME/.local/state/omarchy/current/plain-bg.png"
  BG_HEX=$(sed -n 's/^[[:space:]]*background[[:space:]]*=[[:space:]]*"\(#[^"]*\)"/\1/p' \
    "$REAL_HOME/.local/state/omarchy/current/theme/colors.toml" 2>/dev/null | head -n1)
  BG_HEX="${BG_HEX:-#1a1b26}"
  BG_SIZE="${MODE%@*}"
  magick -size "$BG_SIZE" "xc:$BG_HEX" "$DEMO_BG"
fi
ln -s "$DEMO_BG" "$DEMO_HOME/.local/state/omarchy/current/background"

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

# Symlink read-only font, terminal, and icon configs from the real HOME.
[[ -e "$REAL_HOME/.local/bin" ]] && ln -s "$REAL_HOME/.local/bin" "$DEMO_HOME/.local/bin"
for cfg in fontconfig ghostty kitty alacritty foot gtk-3.0 gtk-4.0 qt6ct nvim xdg-terminals.list hyprland-xdg-terminals.list; do
  [[ -e "$REAL_HOME/.config/$cfg" ]] && ln -s "$REAL_HOME/.config/$cfg" "$DEMO_HOME/.config/$cfg"
done
for shdir in applications icons fonts nvim; do
  [[ -e "$REAL_HOME/.local/share/$shdir" ]] && ln -s "$REAL_HOME/.local/share/$shdir" "$DEMO_HOME/.local/share/$shdir"
done

# Link this checkout as the plugin and stage bar modules.
# Prefer the user's own space-git.qml (`branch · ↑1 ↓2`) if present.
ln -s "$REPO" "$DEMO_HOME/.config/omarchy/plugins/com.t4t5.spaces"
ln -s "$REPO/hypr/omarchy-spaces.lua" "$DEMO_HOME/.config/hypr/omarchy-spaces.lua"
[[ -e "$REAL_HOME/.config/hypr/looknfeel.lua" ]] && ln -s "$REAL_HOME/.config/hypr/looknfeel.lua" "$DEMO_HOME/.config/hypr/looknfeel.lua"
[[ -f "$REPO/examples/tab-icons/tab-icons.qml" ]] && cp "$REPO/examples/tab-icons/tab-icons.qml" "$DEMO_HOME/.config/omarchy/bar/modules/tab-icons.qml"
if [[ -f "$REAL_HOME/.config/omarchy/bar/modules/space-git.qml" ]]; then
  cp "$REAL_HOME/.config/omarchy/bar/modules/space-git.qml" "$DEMO_HOME/.config/omarchy/bar/modules/space-git.qml"
elif [[ -f "$REPO/examples/space-git/space-git.qml" ]]; then
  cp "$REPO/examples/space-git/space-git.qml" "$DEMO_HOME/.config/omarchy/bar/modules/space-git.qml"
fi

# Helper widget to open a space's right-click menu on demand for static shots.
cat > "$DEMO_HOME/.config/omarchy/bar/modules/open-menu.qml" <<'QML'
import QtQuick

Item {
  property var spaces: null
  property var sidebar: null
  property var settings: ({})
  visible: false
  implicitHeight: 0

  Timer {
    interval: 900
    running: true
    repeat: false
    onTriggered: {
      if (!parent.spaces || !parent.spaces.space) return
      var id = (parent.settings && parent.settings.targetId) || parent.spaces.space.id
      var x = (parent.settings && parent.settings.x) || 175
      var y = (parent.settings && parent.settings.y) || 84
      parent.spaces.openSpaceMenu(id, x, y)
    }
  }
}
QML

if [[ -n "$SHELL_JSON" ]]; then
  cp "$SHELL_JSON" "$DEMO_HOME/.config/omarchy/shell.json"
else
  # Put the clock on the right so it never collides with expanded tabs on 1440x810.
  cat > "$DEMO_HOME/.config/omarchy/shell.json" <<'JSON'
{
  "version": 1,
  "bar": {
    "position": "top",
    "transparent": false,
    "layout": {
      "left": [
        { "id": "com.t4t5.spaces" }
      ],
      "centerBegin": [],
      "center": [],
      "centerEnd": [],
      "right": [
        { "id": "omarchy.clock", "format": "ddd d MMM HH:mm" }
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

if [[ "$SHOW_CURSOR" -eq 1 ]]; then
  CURSOR_LUA=$'    inactive_timeout = 0,\n    no_hardware_cursors = true,'
else
  CURSOR_LUA=$'    inactive_timeout = 1,'
fi

# Load ONLY Omarchy's look/theme/window rules (never default.hypr.autostart!),
# so we never spawn a duplicate omarchy-shell or touch host systemd/D-Bus.
cat > "$DEMO_HOME/.config/hypr/hyprland.lua" <<LUA
dofile((os.getenv("OMARCHY_PATH") or "/usr/share/omarchy") .. "/default/hypr/bootstrap.lua")
require("default.hypr.helpers")
local require_optional = require("default.hypr.require_optional")
require("default.hypr.looknfeel")
require("default.hypr.windows")
require_optional.module("omarchy.current.theme.hyprland")
pcall(require, "hypr.looknfeel")

hl.config({
  misc = {
    disable_watchdog_warning = true,
    disable_hyprland_logo = true,
    disable_splash_rendering = true,
  },
  cursor = {
$CURSOR_LUA
  },
})

hl.monitor({ output = "HEADLESS-1", mode = "$MODE", position = "0x0", scale = $SCALE })
hl.monitor({ output = "WAYLAND-1", disabled = true })

-- Keep windows 100% opaque so wallpapers never bleed through demo terminals.
o.window(".*", { opacity = "1.0 override 1.0 override" })
LUA

# Write helper library that scenarios can source via `source "$DEMO_HELPERS"`.
DEMO_HELPERS="$DEMO_HOME/helpers.sh"
cat > "$DEMO_HELPERS" <<'SH'
# Clean Neovim flags: disable all LSPs (prevents Mason/rust-analyzer error toasts),
# skip swapfiles, and keep lines crisp with nowrap.
NVIM_CLEAN_ARGS=(-R --cmd "lua vim.lsp.start = function() end; vim.lsp.enable = function() end" -c "set noswapfile nowrap")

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

restart_shell() {
  if [[ -f "$DEMO_RT/qs.pid" ]]; then
    local old_pid
    old_pid=$(cat "$DEMO_RT/qs.pid" 2>/dev/null || true)
    if [[ -n "$old_pid" ]]; then
      kill "$old_pid" 2>/dev/null || true
      wait "$old_pid" 2>/dev/null || true
    fi
    rm -f "$DEMO_RT/qs.pid"
    sleep 0.4
  fi
  OMARCHY_STARTUP_BACKGROUND="$DEMO_BG" \
    QS_DISABLE_FILE_WATCHER=1 QS_NO_RELOAD_POPUP=1 QS_DISABLE_CRASH_HANDLER=1 \
    quickshell -p "$OMARCHY_PATH/shell" >"$LOG_DIR/qs.log" 2>&1 &
  echo $! > "$DEMO_RT/qs.pid"
  for _ in $(seq 60); do
    omarchy-shell shell ping >/dev/null 2>&1 && break
    sleep 0.2
  done
  sleep 1.2
}

grab_shot() {
  local out="$1"
  local crop="${2:-full}"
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
  local crop="${3:-full}"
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
  if [[ -f "$DEMO_RT/qs.pid" ]]; then
    kill "$(cat "$DEMO_RT/qs.pid" 2>/dev/null)" 2>/dev/null || true
  fi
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
export DEMO_HOME DEMO_RT DEMO_BIN DEMO_BG DEMO_HELPERS REPO LOG_DIR
export DEMO_VPTR="$SCRIPT_DIR/vptr.py"

hyprctl output create headless HEADLESS-1 >/dev/null
sleep 0.4
hyprctl dispatch focusmonitor HEADLESS-1 >/dev/null || true

# Start a single controlled quickshell instance.
source "$DEMO_HELPERS"
restart_shell

bash "$SCENARIO"
