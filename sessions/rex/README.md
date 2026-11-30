# `space-rex`

Rex personal server companion for [Omarchy Spaces](../../README.md).

`space-rex` runs outside core `space` and integrates purely through Spaces' public primitives (`config.toml`'s `shell` hook, `space new`/`space tab new`/`space terminal --exec`, `--beside`, `space meta`, `space events`, and `attached/<pid>.json`). It connects to a local Rex personal server over Unix WebSockets (`rex.control.v1` + `rex.data.terminal.v1`) with zero native or async runtime dependencies.

## Install

Install `space-rex` and enable its background `systemd --user` daemon (`space-rex.service`):

```sh
just rex-install
```

`just rex-install` installs the binary, sets up and starts `space-rex.service`, checks whether your Rex server is reachable, and leaves your config and Hyprland keybindings untouched. The daemon subscribes to `space events` and Rex so panes opened on another device (such as Rex for iOS) adopt silently into Spaces, space renames and cross-space moves stay in sync, and closing a window with `Super+W` hides its Rex block immediately via Rex's `undoable` close while rolling it back automatically if Hyprland exits or the session stops within 8 seconds.

To uninstall `space-rex` and its user service:

```sh
just rex-uninstall
```

## Enable in Spaces

Keep all your normal `space` keybindings (`Super+Enter`, `Super+N`, `Super+T`) and bar/sidebar `+` buttons as they are—just add one line to `~/.config/omarchy-spaces/config.toml`:

```toml
shell = ["space-rex", "shell"]
```

Every terminal Spaces opens then runs in a Rex block in its space's Rex session, falling back to your `$SHELL` if Rex is offline. For a plain local terminal anyway, run `space terminal --exec -- "$SHELL"`.

## Usage

```sh
space-rex shell
space-rex attach [block:...|session:...|label]
space-rex ls [--json]
space-rex daemon [--close-grace-ms MS] [--no-adopt] [--no-close]
```
