# `space-rex`

Rex session provider for [Omarchy Spaces](../../README.md).

`space-rex` runs outside core `space` and integrates purely through Spaces' public primitives (`config.toml`'s `[terminal] wrapper`, `space <name>` external subcommand dispatch, `space new`/`space tab new`/`space terminal --exec`, `--beside`, `space current --json`, `space meta`, `space events`, OSC 7577, `windows/<pid>.json`, `groups/<id>.json`, and `providers/<id>.json`). It connects to a local Rex personal server over Unix WebSockets and to remote Rex servers over `ssh://` (or `tcp://`/`http://`) with zero native or async runtime dependencies.

## Install

`space-rex` comes with `space`: each release's archive holds both, and the systemd user unit for its daemon, `space-rex.service`. The Omarchy plugin installs them into `~/.local/bin` and `~/.local/share/systemd/user`, updates them together and removes them together. Nothing runs until you turn it on.

## Turn it on

This needs a Rex server running on this computer. [The Rex guide](../../docs/guide/rex.md) walks through the whole setup, from installing Rex and pairing your phone over Tailscale to these two steps.

1. Add this to `~/.config/omarchy-spaces/config.toml`, keeping your normal `space` keybindings (`Super+Enter`, `Super+N`, `Super+T`) and the bar and sidebar `+` buttons as they are:

   ```toml
   [terminal]
   wrapper = ["space", "rex", "shell"]
   ```

2. Start the daemon, now and at each login:

   ```sh
   systemctl --user enable --now space-rex
   ```

Every terminal Spaces opens then runs in a Rex block in its space's Rex session, with splits on a tab sharing a Rex window. If Rex is offline, you get your `$SHELL`. For a plain local terminal anyway, run `space terminal --exec -- "$SHELL"`.

The daemon keeps the two in step: blocks opened in Rex show up in their space (`--adopt-new-spaces` also opens a space for a Rex session from another device), renames and moves go both ways, and closing a window with `Super+W` closes its block, unless Hyprland or your session was ending. A window on the scratchpad keeps its block. A space's Rex session lasts as long as the space: closing its last window leaves the session open, empty, as the space stays, and a new terminal there opens in it again. Closing the space closes its session, and ending the session in Rex closes the space, unless it holds other windows, such as a browser: they stay, and a new terminal there starts a new session.

To turn it off, take `[terminal] wrapper` out again and run `systemctl --user disable --now space-rex`.

## Packaging

Outside Omarchy, install `space-rex` beside `space` (it finds `space` next to itself first, then on `PATH`) and `space-rex.service` where your distribution keeps user units, such as `/usr/lib/systemd/user/`. Its `ExecStart` expects `~/.local/bin/space-rex`, so change that to where the binary goes.

## From source

In a clone of this repository, `just rex-install` builds `space-rex` with cargo into `~/.cargo/bin` and enables a unit for it in `~/.config/systemd/user`, which takes precedence over the plugin's; `just rex-uninstall` removes both. Updates leave a build from source alone.

## Usage

`space` forwards `space rex ...` to `space-rex ...`, so you can run it through `space`:

```sh
space rex [--server NAME|ENDPOINT] ls [--json]
space rex [--server NAME|ENDPOINT] attach [block:...|host:block:...|session:...|label]
space rex [--server NAME|ENDPOINT] new [HOST] [--dir DIR] [--name NAME] [--silent] [--json]
space rex [--server NAME|ENDPOINT] exec [HOST] [--cwd DIR] -- <cmd...>
space rex [--server NAME|ENDPOINT] shell [-- <cmd...>]
space rex host add <ENDPOINT> [--name NAME] [--label LABEL] [--icon GLYPH] [--no-adopt] [--no-close] [--check]
space rex host login <NAME>
space rex host rm <NAME>
space rex host ls [--json]
space rex daemon [--close-grace-ms MS] [--adopt-new-spaces] [--no-adopt] [--no-close]
```

Remote hosts are stored in `~/.config/omarchy-spaces/rex.toml` and hot-reloaded by `space rex daemon`. Each configured host appears in the Spaces sidebar under its own collapsible group (`rex.<name>`, via `$XDG_RUNTIME_DIR/omarchy-spaces/groups/rex.<name>.json`), and new tabs or splits opened inside a remote space route automatically to that host's Rex server. While the daemon runs, it also offers discovering and adding hosts from the sidebar's **Add a host** dialog (`providers/rex.json`), which runs `host discover` and `host add --check`.
