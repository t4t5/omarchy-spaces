# `space-rex`

Rex personal server companion for [Omarchy Spaces](../../README.md).

`space-rex` runs outside core `space` and integrates purely through Spaces' public primitives (`space new/tab/terminal --exec`, `--beside`, `space meta`, `space events`, and `attached/<pid>.json`). It connects to a local Rex personal server over Unix WebSockets (`rex.control.v1` + `rex.data.terminal.v1`) with zero native or async runtime dependencies.

## Install

```sh
just install-rex
# or: cargo install --path sessions/rex
```

## Run the companion daemon

The daemon subscribes to `space events` and your Rex server so panes created on another device (such as Rex for iOS) are silently adopted into Spaces, space renames and cross-space window moves stay in sync, and closing a desktop window closes its Rex block after a short grace period while preserving sessions across logouts and Hyprland restarts.

```sh
mkdir -p ~/.config/systemd/user
cp sessions/rex/systemd/space-rex.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now space-rex.service
```

## Usage

```sh
space-rex new [dir] [--name NAME] [--fallback-local] [-- <cmd...>]
space-rex tab [-s SPACE] [--dir DIR] [--name NAME] [--fallback-local] [-- <cmd...>]
space-rex terminal [-s SPACE | --beside WINDOW] [--fallback-local] [-- <cmd...>]
space-rex attach [block:...|session:...|label]
space-rex ls [--json]
space-rex daemon [--close-grace-ms MS] [--no-adopt] [--no-close]
```

## Per-space keybinding wrapper

`space-rex` stores the linked Rex session ID on each space as `rex.session` in `space meta`. You can bind `Super+Enter` to a short wrapper so Rex spaces open Rex panes while local spaces keep opening plain local shells:

```sh
#!/usr/bin/env bash
if space meta get rex.session >/dev/null 2>&1; then
  exec space-rex terminal --fallback-local "$@"
else
  exec space terminal "$@"
fi
```
