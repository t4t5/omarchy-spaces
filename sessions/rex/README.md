# `space-rex`

Rex personal server companion for [Omarchy Spaces](../../README.md).

`space-rex` runs outside core `space` and integrates purely through Spaces' public primitives (`space new/tab/terminal --exec`, `--beside`, `space meta`, `space events`, and `attached/<pid>.json`). It connects to a local Rex personal server over Unix WebSockets (`rex.control.v1` + `rex.data.terminal.v1`) with zero native or async runtime dependencies.

## Install

Install `space-rex` and enable its background `systemd --user` daemon (`space-rex.service`):

```sh
just rex-install
```

`just rex-install` installs the binary, sets up and starts `space-rex.service`, checks whether your Rex server is reachable, and leaves your Hyprland keybindings untouched. The daemon subscribes to `space events` and Rex so panes opened on another device (such as Rex for iOS) adopt silently into Spaces, space renames and cross-space moves stay in sync, and closing a window with `Super+W` closes its Rex block after an 8-second grace period while preserving sessions across logouts and Hyprland restarts.

To uninstall `space-rex` and its user service:

```sh
just rex-uninstall
```

## Keybindings

Like Spaces itself, `space-rex` binds no keys automatically. Pick whichever workflow fits you in `~/.config/hypr/bindings.lua` (inside your `omarchy-spaces` block), then run `hyprctl reload`:

**Option 1 — Rex everywhere** (falls back to a plain local terminal if Rex isn't running):

```lua
o.rebind("SUPER + RETURN", "Terminal", "space-rex terminal --fallback-local")
o.rebind("SUPER + N", "New space", "space-rex new --fallback-local")
```

**Option 2 — Rex inside Rex spaces, local elsewhere** (`--auto` opens a Rex pane whenever the space is linked to Rex, and a plain local terminal otherwise):

```lua
o.rebind("SUPER + RETURN", "Terminal", "space-rex terminal --auto")
o.rebind("SUPER + SHIFT + N", "New Rex space", "space-rex new --fallback-local")
```

## Usage

```sh
space-rex new [dir] [--name NAME] [--fallback-local] [-- <cmd...>]
space-rex tab [-s SPACE] [--dir DIR] [--name NAME] [--auto] [--fallback-local] [-- <cmd...>]
space-rex terminal [-s SPACE | --beside WINDOW] [--auto] [--fallback-local] [-- <cmd...>]
space-rex attach [block:...|session:...|label]
space-rex ls [--json]
space-rex daemon [--close-grace-ms MS] [--no-adopt] [--no-close]
```
