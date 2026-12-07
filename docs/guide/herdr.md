# Herdr

With [Herdr](https://herdr.dev) (`herdr-core` / `hc`), every terminal you open in a space also lives in `herdr-core` and shows up in the Herdr app, grouped under the same spaces, tabs, and splits.

## 1. Install `hc` (`herdr-core`)

Install `hc` so it is on your `PATH`, and make sure `hc ls` works.

## 2. Build and start `space-herdr`

From a clone of this repository:

```sh
just herdr-install
```

This installs `space-herdr` into `~/.cargo/bin` and starts `space-herdr.service` so Spaces and the Herdr app stay in sync in the background.

## 3. Hook up Spaces

Add this to `~/.config/omarchy-spaces/config.toml`:

```toml
[terminal]
wrapper = ["space", "herdr", "shell"]
```

That's it. Open a new terminal with `space terminal` (or bind `spaces.terminal()` to `Super+Enter`, as in [Keys](keys.md)). It now runs in `herdr-core` under its space and tab, so you'll see it in the Herdr app too. Splits on the same tab share a Herdr tab, renames and moves sync both ways, and closing a terminal closes it in Herdr as well.

To check live terminals from the command line, run `space herdr ls`.

## Good to know

- Terminals you already had open stay as they are. Only new ones go through Herdr.
- If `hc` isn't installed or `herdr-core` isn't reachable, new terminals fall back to your normal shell.
- Want a plain terminal for once? `space terminal --exec -- "$SHELL"`
- Plain ad-hoc `hc run` commands (for example background helpers spawned by an agent) aren't linked to a Herdr space, so Spaces leaves them alone.
- Open windows survive `hc server restart` and Hyprland restarts; `space restore` reattaches to live terminals and skips ones that have exited.
- To turn it off again, take the `wrapper` line out of `config.toml` and run `just herdr-uninstall` (or `systemctl --user disable --now space-herdr`).

For CLI options and implementation details, see [`space-herdr`](../../sessions/herdr/README.md).
