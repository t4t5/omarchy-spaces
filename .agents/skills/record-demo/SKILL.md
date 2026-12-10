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

- `wf-recorder` (for MP4/GIF recordings), `grim` (for PNG stills), `ffmpeg`, `jq`, and `Hyprland`.
- Running [demo-session.sh](./scripts/demo-session.sh) needs access to the host Wayland socket (`/run/user/$UID/wayland-*`), so run it outside the sandbox when prompted.

## How to use

1. Write a scenario script (e.g. in your scratch directory) that sources `"$DEMO_HELPERS"`, populates dummy spaces/tabs/states, and calls `grab_shot` or `rec_start` / `rec_stop`.
2. Optionally prepare custom `shell.json` or `config.toml` files for the showcase (e.g. `tab-icons`, kanji numerals, `space-git`, or custom `[[menu.space]]` entries).
3. Run the scenario through [demo-session.sh](./scripts/demo-session.sh):

```sh
.agents/skills/record-demo/scripts/demo-session.sh /path/to/scenario.sh \
  --shell-json /path/to/shell.json \
  --config-toml /path/to/config.toml
```

4. Always visually inspect the captured PNGs (or extracted video frames) with `read_file` before sharing or committing them. Check for cut-off labels, frozen cursors, missing icons, or clipped panes.

## Available environment and helpers inside a scenario

`demo-session.sh` exports `DEMO_HOME`, `DEMO_RT`, `DEMO_HELPERS`, `REPO`, `LOG_DIR`, plus isolated `HOME`, `XDG_*`, `WAYLAND_DISPLAY`, `HYPRLAND_INSTANCE_SIGNATURE`, and `PATH` (with a `uwsm-app` shim so terminals launch inside the headless compositor instead of host systemd). It also pre-copies `examples/tab-icons/tab-icons.qml` and `examples/space-git/space-git.qml` into `$DEMO_HOME/.config/omarchy/bar/modules/`.

After `source "$DEMO_HELPERS"`:

- `wait_win <space_id> <count>` — waits until `<space_id>` has at least `<count>` windows.
- `grab_shot <out.png> [crop]` — captures `HEADLESS-1` with `grim` and crops via `ffmpeg`. Default crop is `1440:810:0:0` (top-left quarter of `2560×1440` at 2× scale, keeping the sidebar, tabs, clock, and window content large and legible). Pass `full` for the uncropped frame.
- `rec_start <raw.mp4>` — starts `wf-recorder` on `HEADLESS-1` at 60fps.
- `rec_stop <raw.mp4> <out.mp4> [crop]` — sends `SIGINT` so the MP4 finalizes cleanly, then crops and encodes to web-ready H.264 (`yuv420p`, `+faststart`). Default crop is `1440:810:0:0`.

## Recipes for realistic dummy states

### Dummy spaces, tabs, and icons

Create clean dummy folders under `$DEMO_HOME/dev/` and open spaces with custom icons and realistic ANSI terminal scripts (or `nvim -R "$REPO/README.md"`):

```sh
mkdir -p "$DEMO_HOME/dev/omarchy-spaces" "$DEMO_HOME/dev/owly"
S1=$(space new "$DEMO_HOME/dev/omarchy-spaces" --name omarchy-spaces --json -- "$SCRIPT_1" | jq -r .id)
wait_win "$S1" 1
space icon "$S1" "󰖲"
space tab rename claude
space tab new -s "$S1" --name nvim -- nvim -R "$REPO/README.md" >/dev/null
wait_win "$S1" 2
```

### Live agent status dots (yellow, green, red)

Switch to your starting space **before** setting background `done` statuses, because focusing a window clears its green `done` dot:

```sh
space go "$S1"
space tab go 1
sleep 0.4
space status set -w "$W_S1" working   # yellow breathing
space status set -w "$W_OWLY" done    # green (clears when owly is focused)
space status set -w "$W_RENCAL" waiting # red
```

### Expanding and collapsing the sidebar

```sh
omarchy-shell shell call com.t4t5.spaces toggleSidebar HEADLESS-1 >/dev/null
sleep 1.0   # allow the slide animation to finish
```

### Simulated remote hosts (Rex / Herdr)

You do not need a live SSH server. Tag remote spaces with `space meta set -s "$ID" group rex.hal-1` and write an ephemeral group report (omitting `pid`/`started` so `space watch` never prunes it) to `$DEMO_RT/omarchy-spaces/groups/rex.hal-1.json` (mode `0600`):

```sh
mkdir -p "$DEMO_RT/omarchy-spaces/groups"
cat > "$DEMO_RT/omarchy-spaces/groups/rex.hal-1.json" <<'JSON'
{
  "version": 1,
  "id": "rex.hal-1",
  "label": "hal-1",
  "icon": "󰒋",
  "online": true,
  "status": "connected",
  "new_command": ["true"],
  "actions": []
}
JSON
chmod 600 "$DEMO_RT/omarchy-spaces/groups/rex.hal-1.json"
```

### Git branches and nested worktrees

Enable `space-git` in `shell.json` under `sidebar.space.widgets` and populate metadata directly without running the background watcher:

```sh
space meta set -s "$S_REPO" git --json '{"branch":"main","dirty":false}'
space meta set -s "$S_WT" git --json '{"branch":"feat/worktrees","dirty":true,"linked":true}'
space meta set -s "$S_WT" parent "$S_REPO"
```

### Framing tips

- Default `2560×1440@60` at `scale=2` cropped to `1440:810:0:0` gives crisp 2× HiDPI text and cleanly fits the expanded sidebar, tabs, clock, and main pane.
- If a shot needs split panes or the bottom sidebar search/globe icons in view, pass `--mode 1440x810@60 --scale 2` (or `1600x900@60`) to `demo-session.sh` and capture with `full` instead of cropping from `2560×1440`.
- Keep README PNGs in `assets/` and upload MP4 videos via GitHub's `user-attachments` so the git repo stays small.

## Pitfalls already handled by `demo-session.sh`

- **`HOME` vs `XDG_CONFIG_HOME`:** `omarchy-shell` reads `$HOME/.config/omarchy/shell.json`, so `demo-session.sh` isolates `HOME` completely while symlinking read-only theme, font, terminal, and icon directories.
- **Socket path length:** `DEMO_RT` is `/tmp/sp-rt` so Quickshell's IPC socket stays well under Linux's 108-byte Unix socket limit.
- **No duplicate bar:** `default.hypr.omarchy` launches `omarchy-shell` via `exec-once`, so `demo-session.sh` waits for `omarchy-shell shell ping` before falling back to manual launch.
- **`uwsm-app` escape:** A shim in `/tmp/sp-bin/uwsm-app` prevents `space new` / `space terminal` from spawning terminals on the host desktop via host systemd.
- **Clean cursor & banners:** `hyprland.lua` disables the watchdog warning, splash, and hides the cursor after 1s of inactivity (`cursor.inactive_timeout = 1`).
