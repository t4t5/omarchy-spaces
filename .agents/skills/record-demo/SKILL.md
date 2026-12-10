---
name: record-demo
description: >-
  Capture clean screenshots and 60fps screen recordings of Omarchy Spaces with
  dummy spaces, custom bar/sidebar configs, fake agent statuses, and simulated
  remote hosts inside an isolated headless Hyprland session without touching the
  user's real spaces or desktop. Use when asked to record a demo video, GIF, or
  screenshot for the README, docs, release notes, or social posts.
---

# Recording Omarchy Spaces Demos

Capture screenshots and videos of Omarchy Spaces inside an isolated nested Hyprland compositor with a `HEADLESS-1` virtual output, a temporary `HOME` (`/tmp/sp-home`), and a temporary `XDG_RUNTIME_DIR` (`/tmp/sp-rt`). The user's real spaces, windows, `shell.json`, and `config.toml` are never modified.

## Prerequisites

- `wf-recorder` (for MP4/GIF recordings), `grim` (for PNG stills), `ffmpeg`, `magick`, `jq`, `python3`, and `Hyprland`.
- Running [demo-session.sh](./scripts/demo-session.sh) needs access to the host Wayland socket (`/run/user/$UID/wayland-*`), so run it outside the sandbox when prompted.

## Visual taste and defaults

Follow these guidelines unless the user asks for something specific:

- **Tight `1440×810` framing at 2× scale (`720×405` logical):** Most of the action is in the top-left corner. Running `HEADLESS-1` natively at `1440x810@60` (`scale=2`) keeps the sidebar, tabs, clock, and split panes large, readable, and completely inside the frame — no awkward mid-word crops, and the bottom sidebar search icon stays in view. Put `omarchy.clock` on the right of the bar so it never collides with expanded tabs.
- **Plain dark wallpaper:** `demo-session.sh` generates a solid-color wallpaper matching the theme's `background` color from `colors.toml` (`#1a1b26` by default) so no "OMARCHY" logo watermark bleeds through translucent terminals. Pass `--wallpaper <file>` only when a custom wallpaper is requested.
- **Keep the space list small (4 spaces):** Use `home`, `owly` (`🦉`), `rencal` (`📅`), and `japanese` (`🇯🇵`) as the baseline set. Only add extra rows for features that require them (e.g. a nested worktree under `owly`, or a `hal-1` remote group with `api-server` and `train-eval`).
- **One status dot by default:** Show only the warm orange (`working`) status dot on a single active space (e.g. `owly`, or `api-server` in a remote-host shot) instead of lighting up all three colors across every row, unless specifically demonstrating all agent states.
- **Always show a gliding cursor in videos:** Pass `--cursor` to `demo-session.sh` and drive the demo with [vptr.py](./scripts/vptr.py) (`zwlr_virtual_pointer_v1`) so viewers can see the pointer glide smoothly, trigger real hover highlights and the pointing-hand cursor, and genuinely click buttons, spaces, and tabs. For static screenshots, omit `--cursor` so the pointer hides cleanly.
- **Clean window content with zero leaks:** Put sample code and markdown files under `$DEMO_HOME/dev/` (outside any real git repo so `gitsigns` blame never displays real names or commit metadata). Always launch Neovim with `"${NVIM_CLEAN_ARGS[@]}"` so LSPs like Mason's `rust-analyzer` never pop up error toasts and lines don't wrap awkwardly.
- **Match the user's git widget:** `demo-session.sh` automatically uses `~/.config/omarchy/bar/modules/space-git.qml` (`branch · ↑1 ↓2`) when present, falling back to `examples/space-git/space-git.qml`.
- **Keep `tab-icons` crisp and recognizable:** Show 3 tabs — e.g. **Claude**, **Chromium**, and **Slack** — rather than cluttering the bar with obscure icons.
- **Always inspect every frame:** Open every generated PNG (and 2–3 verification stills captured mid-recording) with `read_file` before sharing. Check for duplicate bars, config error banners, LSP error toasts, leaked git-blame names, clipped text, or off-target cursor clicks.
- **Keep the git repo small:** Commit crisp static PNGs in `assets/`, and upload MP4 recordings via GitHub's `user-attachments` drag-and-drop URLs.

## How to use

1. Write a scenario script (e.g. in your scratch directory) that sources `"$DEMO_HELPERS"`, sets up dummy spaces/tabs/states, and calls `grab_shot` or records with `wf-recorder` + `vptr.py`.
2. Run the scenario through [demo-session.sh](./scripts/demo-session.sh):

```sh
# Static screenshots (cursor hidden):
.agents/skills/record-demo/scripts/demo-session.sh /path/to/shots.sh \
  --shell-json /path/to/shell.json \
  --config-toml /path/to/config.toml

# 60fps video with visible cursor + real virtual pointer clicks:
.agents/skills/record-demo/scripts/demo-session.sh /path/to/hero.sh --cursor
```

## Available environment and helpers inside a scenario

`demo-session.sh` exports `DEMO_HOME`, `DEMO_RT`, `DEMO_BIN`, `DEMO_BG`, `DEMO_HELPERS`, `DEMO_VPTR`, `REPO`, and `LOG_DIR`, plus isolated `HOME`, `XDG_*`, `WAYLAND_DISPLAY`, `HYPRLAND_INSTANCE_SIGNATURE`, and `PATH` (with a `uwsm-app` shim so terminals stay inside the headless compositor). It stages `tab-icons.qml`, `space-git.qml` (preferring the user's own), and `open-menu.qml` in `$DEMO_HOME/.config/omarchy/bar/modules/`.

After `source "$DEMO_HELPERS"`:

- `NVIM_CLEAN_ARGS` — array of flags (`-R`, disables `vim.lsp.start`/`vim.lsp.enable`, sets `noswapfile nowrap`). Use `nvim "${NVIM_CLEAN_ARGS[@]}" "$file"`.
- `wait_win <space_id> <count>` — waits until `<space_id>` has at least `<count>` windows.
- `restart_shell` — cleanly restarts the isolated `quickshell` instance after you rewrite `$DEMO_HOME/.config/omarchy/shell.json`, so one scenario can capture multiple configs back to back.
- `grab_shot <out.png> [crop]` — captures `HEADLESS-1` with `grim` (`full` by default on native `1440×810`, or pass an `ffmpeg` crop string like `1440:810:0:0`).
- `rec_start <raw.mp4>` and `rec_stop <raw.mp4> <out.mp4> [crop]` — starts and cleanly stops `wf-recorder` at 60fps, then encodes a web-ready H.264 MP4 (`yuv420p`, `+faststart`).

## Choreography with `vptr.py` (for videos)

In video scenarios (`--cursor`), drive the UI with [vptr.py](./scripts/vptr.py) instead of silent CLI switches. `VirtualPointer` speaks `zwlr_virtual_pointer_v1` directly to `$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY` (never touching the host mouse), gliding at 60Hz with cubic ease-in-out and a subtle natural arc, hovering briefly (`~0.16–0.18s`) so the hover highlight and pointing hand appear, and sending genuine clicks (`click()` / `right_click()`):

```python
import os, sys, time
sys.path.insert(0, os.path.dirname(os.environ["DEMO_VPTR"]))
from vptr import VirtualPointer

ptr = VirtualPointer(720, 405)   # logical size of 1440x810 @ scale 2
ptr.move(280, 175)               # resting position before recording starts

# Expand sidebar by clicking top-left Omarchy toggle
ptr.glide(22, 13, dur=0.55, arc=-16)
time.sleep(0.18)
ptr.click()
time.sleep(0.75)

# Hover and click `owly` (row 1)
ptr.glide(84, 82, dur=0.45, arc=12)
time.sleep(0.18)
ptr.click()
```

### Measured logical coordinates (`1440×810` at `scale=2` → `720×405`)

- **Top bar vertical center:** `y = 13`
- **Top-left Omarchy toggle (expand sidebar):** `(22, 13)`
- **Sidebar collapse toggle (when expanded, default `width: 200`):** `(178, 13)`
- **Sidebar rows (center `x = 84`):**
  - Row 0 (`home`): `y = 47`
  - Row 1 (`owly`): `y = 82`
  - Row 2 (`rencal`): `y = 117`
  - Row 3 (`japanese`): `y = 152`
- **Top bar Tab 2 (with 200px sidebar expanded):** `x ≈ 305–320, y = 13` (grab a quick verification still right before `ptr.click()` to confirm exact alignment if Tab 1's name length changes).

## Recipes for dummy states

### Dummy spaces, side-by-side splits, and clean Neovim

Create standalone dummy files under `$DEMO_HOME/dev/` (not inside a git repo), sleep ~0.6s after opening `nvim` tabs so they finish drawing before switching away, and start on `home` if your hero opens by expanding the sidebar:

```sh
S_OWLY=$(space new "$DEMO_HOME/dev/owly" --name owly --json -- "$SCRIPT_CLAUDE" | jq -r .id)
wait_win "$S_OWLY" 1
space icon "$S_OWLY" "🦉"
space tab rename claude
W_OWLY=$(space window ls --json | jq -r --arg s "$S_OWLY" '.windows[] | select(.space == $s) | .address' | head -n1)

# Add a side-by-side Neovim pane on Tab 1
space terminal -s "$S_OWLY" -- nvim "${NVIM_CLEAN_ARGS[@]}" "$DEMO_HOME/dev/owly/concurrent.rs" >/dev/null
wait_win "$S_OWLY" 2
sleep 0.6

# Single warm orange (`working`) dot on owly
space status set -w "$W_OWLY" working
```

### Real app icons for `tab-icons` (Claude, Chromium, Slack)

`space watch` reads `/proc/<pid>/comm` to detect the program running in a terminal. A plain bash script reports `bash`, so set the process name via `prctl(PR_SET_NAME)` in fake binaries placed in `$DEMO_BIN`:

```sh
cat > "$DEMO_BIN/claude" <<'SH'
#!/usr/bin/env bash
# ...print mock Claude output...
exec python3 -c 'import ctypes,time; ctypes.CDLL("libc.so.6").prctl(15, b"claude", 0, 0, 0); time.sleep(600)'
SH
chmod +x "$DEMO_BIN/claude"
```

Then configure `tab-icons` in `shell.json` with `"iconDir": "$OMARCHY_PATH/shell/plugins/agents/assets"` (for `claude.svg`), `"/usr/share/icons/hicolor/128x128/apps/chromium.png"` for `chromium`, and a clean SVG for `slack`.

### Git branches (`space-git`) and nested worktrees (`space-worktree`)

With the user's `space-git.qml`, populate `ahead` / `behind` counts directly via `space meta set`:

```sh
space meta set -s "$S_OWLY" git --json '{"branch":"main","ahead":2,"behind":0,"linked":false}'
space meta set -s "$S_RENCAL" git --json '{"branch":"fix/caldav-sync","ahead":1,"behind":2,"linked":false}'
```

For nested worktrees + custom right-click menu, nest a worktree space under `owly` and either right-click it with `vptr.py` or add `{ "id": "open-menu", "type": "qml", "targetId": "$S_OWLY", "x": 175, "y": 84 }` to `sidebar.widgets` in `shell.json`:

```sh
space meta set -s "$S_WT" parent "$S_OWLY"
space meta set -s "$S_WT" git --json '{"branch":"feat/awdl","ahead":3,"behind":0,"linked":true}'
```

### Simulated remote hosts (Rex / Herdr)

Tag remote spaces with `space meta set -s "$ID" group rex.hal-1` and write an ephemeral group report to `$DEMO_RT/omarchy-spaces/groups/rex.hal-1.json` (mode `0600`):

```sh
SELF_STARTED=$(sed 's/.*) //' "/proc/$$/stat" | cut -d' ' -f20)
cat > "$DEMO_RT/omarchy-spaces/groups/rex.hal-1.json" <<JSON
{
  "version": 1,
  "id": "rex.hal-1",
  "label": "hal-1",
  "icon": "󰒋",
  "online": true,
  "status": "connected",
  "new_command": ["/usr/bin/true"],
  "pid": $$,
  "started": "$SELF_STARTED"
}
JSON
chmod 600 "$DEMO_RT/omarchy-spaces/groups/rex.hal-1.json"
```

## Pitfalls already handled by `demo-session.sh`

- **Never load `default.hypr.autostart`:** Loading `default.hypr.omarchy` would run `autostart.lua` (spawning a second `omarchy-shell` that draws a duplicate bar, plus running `dbus-update-activation-environment` against the host session). `demo-session.sh` loads only Omarchy's look/theme/window modules and starts one controlled `quickshell` via `restart_shell`.
- **`HOME` vs `XDG_CONFIG_HOME`:** `omarchy-shell` reads `$HOME/.config/omarchy/shell.json`, so `demo-session.sh` isolates `HOME` completely while symlinking read-only theme, font, terminal, and icon directories.
- **Socket path length:** `DEMO_RT` is `/tmp/sp-rt` so Quickshell's IPC socket stays well under Linux's 108-byte Unix socket limit.
- **`uwsm-app` escape:** A shim in `/tmp/sp-bin/uwsm-app` prevents `space new` / `space terminal` from spawning terminals on the host desktop via host systemd.
- **Headless cursor visibility:** `hyprctl dispatch movecursor` does not drive hover/click events cleanly on `HEADLESS-1`; use `vptr.py` (`zwlr_virtual_pointer_v1`) with `--cursor` (`inactive_timeout = 0`, `no_hardware_cursors = true`).
- **Neovim LSP toasts & git blame:** Mason launches LSPs like `rust-analyzer` by absolute path, so `NVIM_CLEAN_ARGS` stubs `vim.lsp.start`/`vim.lsp.enable` via `--cmd` instead of relying on `PATH` shims, and demo files live outside git repos so `gitsigns` never displays blame lines.
