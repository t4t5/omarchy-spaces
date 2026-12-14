# `space-herdr`

Herdr (`herdr-core` / `hc`) session provider for [Omarchy Spaces](../../README.md).

`space-herdr` runs outside core `space` and composes purely on Spaces' public primitives (`config.toml`'s `[terminal] wrapper`, `space <name>` external subcommand dispatch, `space new`/`space tab new`/`space terminal --exec`, `--beside`, `space current --json`, `space meta`, `space events`, OSC 7501/7577 via `space shell`, `windows/<pid>.json`, `groups/<id>.json`, and `providers/<id>.json`). On the Herdr side it reuses the `hc` CLI directly (`hc connect`, `hc events --json`, and `hc attach`) and keeps spaces, tabs, splits, and labels in sync with `herdr-core`'s shared `herdr-app` layout document.

## Install

`space-herdr` comes with `space`: each release's archive holds `space`, `space-rex`, and `space-herdr` along with their systemd user units. The Omarchy plugin installs them into `~/.local/bin` and `~/.local/share/systemd/user`, updates them together, and removes them together. Nothing runs until you turn it on.

## From source

Install `hc` (`herdr-core`), then from a clone of this repository run:

```sh
just herdr-install
```

This builds `space-herdr` with cargo into `~/.cargo/bin` and enables `~/.config/systemd/user/space-herdr.service`, which takes precedence over the plugin's. To remove both, run `just herdr-uninstall`.

## Turn it on

See [the Herdr guide](../../docs/guide/herdr.md) for the full walkthrough. In short:

1. Add this to `~/.config/omarchy-spaces/config.toml`:

   ```toml
   [terminal]
   wrapper = ["space", "herdr", "shell"]
   ```

2. Start the daemon, now and at each login:

   ```sh
   systemctl --user enable --now space-herdr
   ```

Every terminal Spaces opens then runs inside `herdr-core` and appears in the Herdr app under its space and tab, with splits on a tab sharing the same Herdr tab. If `hc` isn't installed or `herdr-core` isn't reachable, you get your normal `$SHELL`. For a plain local terminal anyway, run `space terminal --exec -- "$SHELL"`.

The daemon (`space-herdr daemon`) keeps Spaces and `herdr-app` in step:

- Terminals opened in `herdr-app` inside a linked space are silently adopted into Spaces (`--adopt-new-spaces` also creates spaces for unlinked local Herdr spaces such as ones started on mobile; remote `hc` machine spaces in `herdr-app` adopt under their sidebar group automatically), while plain ad-hoc `hc run` CLI commands without a space are left alone.
- Space and tab renames sync both ways, and moving a terminal to another space or tab updates the `herdr-app` layout and `where` labels.
- Closing a window (`Super+W`) kills its Herdr terminal after a short debounce unless Hyprland or your session is ending; windows moved to the scratchpad stay alive.
- Attached windows survive `hc server restart` by reconnecting automatically.
- Configured `hc` remote machines appear as collapsible sidebar groups (`groups/herdr.<name>.json`), and while the daemon runs it registers `providers/herdr.json` so you can discover and add SSH hosts from the sidebar's **Add a host** dialog.

To turn it off, take `[terminal] wrapper` out of `config.toml` and run `systemctl --user disable --now space-herdr`.

## Usage

`space` forwards `space herdr ...` to `space-herdr ...`:

```sh
space herdr [--session NAME] ls [--json]
space herdr [--session NAME] attach [t7|name|machine/t7] [--close-on-hangup] [--no-reconnect]
space herdr [--session NAME] new [MACHINE] [--dir DIR] [--name NAME] [--silent] [--json]
space herdr [--session NAME] exec [MACHINE] [--cwd DIR] -- <cmd...>
space herdr [--session NAME] shell [--machine MACHINE] [-- <cmd...>]
space herdr [--session NAME] machine add [TARGET] [--name NAME] [--via CMD] [--remote-session S] [--install] [--temp] [--check]
space herdr [--session NAME] machine login <NAME>
space herdr [--session NAME] machine rm <NAME>
space herdr [--session NAME] machine ls [--json]
space herdr [--session NAME] daemon [--adopt-new-spaces] [--no-adopt] [--no-close]
```
