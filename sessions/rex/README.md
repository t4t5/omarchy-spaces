# `space-rex`

Rex personal server companion for [Omarchy Spaces](../../README.md).

`space-rex` runs outside core `space` and integrates purely through Spaces' public primitives (`config.toml`'s `[terminal] command`, `space new`/`space tab new`/`space terminal --exec`, `--beside`, `space current --json`, `space meta`, `space events`, OSC 7577, and `windows/<pid>.json`). It connects to a local Rex personal server over Unix WebSockets (`rex.control.v1` + `rex.data.terminal.v1`) with zero native or async runtime dependencies.

## Install

`space-rex` comes with each release of Omarchy Spaces, but only downloads when you ask for it. With the plugin installed, run:

```sh
~/.config/omarchy/plugins/com.t4t5.spaces/sessions/rex/install.sh
```

It downloads the `space-rex` built for the plugin's version into `~/.local/bin`, beside `space`, checks it against the release's checksum, sets up and starts its background `systemd --user` daemon (`space-rex.service`), checks whether your Rex server is reachable, and leaves your config and Hyprland keybindings untouched. From then on it updates along with `space` whenever the plugin updates, and removing the plugin removes it too. The daemon subscribes to `space events` and Rex so new blocks in spaces linked with `rex.session` adopt silently into Spaces (pass `--adopt-new-spaces` to also open new Spaces for unlinked Rex sessions from other devices), space and tab names follow renames made in either Spaces or Rex, cross-space moves stay in sync, and closing a window with `Super+W` hides its Rex block immediately via Rex's `undoable` close while rolling it back automatically if Hyprland exits or the session stops within 8 seconds. Moving a window to Hyprland's scratchpad keeps its Rex block open because the daemon checks live `windows/*.json` reports before closing or adopting.

To stop using it but keep the plugin:

```sh
~/.config/omarchy/plugins/com.t4t5.spaces/sessions/rex/install.sh --uninstall
```

### From source

In a clone of this repository, `just rex-install` builds `space-rex` with cargo instead, into `~/.cargo/bin`, and sets up the same service; `just rex-uninstall` removes both. Updates leave a build from source alone.

## Enable in Spaces

Keep all your normal `space` keybindings (`Super+Enter`, `Super+N`, `Super+T`) and bar/sidebar `+` buttons as they are—just add this to `~/.config/omarchy-spaces/config.toml`:

```toml
[terminal]
command = ["space-rex", "shell"]
```

Every terminal Spaces opens then runs in a Rex block in its space's Rex session (mapping splits on the same Spaces tab to `session.new_split` in the same Rex window, and running commands passed via `space new/tab/terminal -- <cmd...>` inside the block), falling back to your `$SHELL` if Rex is offline. For a plain local terminal anyway, run `space terminal --exec -- "$SHELL"`.

## Usage

```sh
space-rex shell [-- <cmd...>]
space-rex attach [block:...|session:...|label]
space-rex ls [--json]
space-rex daemon [--close-grace-ms MS] [--adopt-new-spaces] [--no-adopt] [--no-close]
```
