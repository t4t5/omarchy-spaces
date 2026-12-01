# `space-rex`

Rex personal server companion for [Omarchy Spaces](../../README.md).

`space-rex` runs outside core `space` and integrates purely through Spaces' public primitives (`config.toml`'s `[terminal] command`, `space new`/`space tab new`/`space terminal --exec`, `--beside`, `space current --json`, `space meta`, `space events`, OSC 7577, and `windows/<pid>.json`). It connects to a local Rex personal server over Unix WebSockets (`rex.control.v1` + `rex.data.terminal.v1`) with zero native or async runtime dependencies.

## Install

`space-rex` comes with `space`: each release's archive holds both, and the systemd user unit for its daemon, `space-rex.service`. The Omarchy plugin installs them into `~/.local/bin` and `~/.local/share/systemd/user`, updates them together and removes them together. Nothing runs until you turn it on.

## Turn it on

1. Add this to `~/.config/omarchy-spaces/config.toml`, keeping your normal `space` keybindings (`Super+Enter`, `Super+N`, `Super+T`) and the bar and sidebar `+` buttons as they are:

   ```toml
   [terminal]
   command = ["space-rex", "shell"]
   ```

2. Start the daemon, now and at each login:

   ```sh
   systemctl --user enable --now space-rex
   ```

Every terminal Spaces opens then runs in a Rex block in its space's Rex session (mapping splits on the same Spaces tab to `session.new_split` in the same Rex window, and running commands passed via `space new/tab/terminal -- <cmd...>` inside the block), falling back to your `$SHELL` if Rex is offline. For a plain local terminal anyway, run `space terminal --exec -- "$SHELL"`.

The daemon subscribes to `space events` and Rex so new blocks in spaces linked with `rex.session` adopt silently into Spaces (pass `--adopt-new-spaces` to also open new Spaces for unlinked Rex sessions from other devices), space and tab names follow renames made in either Spaces or Rex, cross-space moves stay in sync, and closing a window with `Super+W` hides its Rex block immediately via Rex's `undoable` close while rolling it back automatically if Hyprland exits or the session stops within 8 seconds. Moving a window to Hyprland's scratchpad keeps its Rex block open because the daemon checks live `windows/*.json` reports before closing or adopting. It waits for your Rex server if it isn't running yet.

To turn it off, take the `[terminal]` command out again and run `systemctl --user disable --now space-rex`.

## Packaging

Outside Omarchy, install `space-rex` beside `space` (it finds `space` next to itself first, then on `PATH`) and `space-rex.service` where your distribution keeps user units, such as `/usr/lib/systemd/user/`. Its `ExecStart` expects `~/.local/bin/space-rex`, so change that to where the binary goes.

## From source

In a clone of this repository, `just rex-install` builds `space-rex` with cargo into `~/.cargo/bin` and enables a unit for it in `~/.config/systemd/user`, which takes precedence over the plugin's; `just rex-uninstall` removes both. Updates leave a build from source alone.

## Usage

```sh
space-rex shell [-- <cmd...>]
space-rex attach [block:...|session:...|label]
space-rex ls [--json]
space-rex daemon [--close-grace-ms MS] [--adopt-new-spaces] [--no-adopt] [--no-close]
```
