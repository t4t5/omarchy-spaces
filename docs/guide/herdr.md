# Herdr

With [Herdr](https://herdr.dev) (`herdr-core` / `hc`), every terminal you open in a space also lives in `herdr-core` and shows up in the Herdr app, grouped under the same spaces, tabs, and splits.

## 1. Install `hc` (`herdr-core`)

Install `hc` so it is on your `PATH`, and make sure `hc ls` works.

## 2. Hook up Spaces

`space-herdr` and `space-herdr.service` are bundled with `space` in each release (or run `just herdr-install` from a checkout to build from source).

Add this to `~/.config/omarchy-spaces/config.toml`:

```toml
[terminal]
wrapper = ["space", "herdr", "shell"]
```

Then start the session provider daemon, now and at each login:

```sh
systemctl --user enable --now space-herdr
```

That's it. Open a new terminal with `space terminal` (or bind `spaces.terminal()` to `Super+Enter`, as in [Keys](keys.md)). It now runs in `herdr-core` under its space and tab, so you'll see it in the Herdr app too. Splits on the same tab share a Herdr tab, renames and moves sync both ways, and closing a terminal closes it in Herdr as well.

To check live terminals from the command line, run `space herdr ls`.

## Good to know

- Terminals you already had open stay as they are. Only new ones go through Herdr.
- If `hc` isn't installed or `herdr-core` isn't reachable, new terminals fall back to your normal shell.
- Want a plain terminal for once? `space terminal --exec -- "$SHELL"`
- Plain ad-hoc `hc run` commands (for example background helpers spawned by an agent) aren't linked to a Herdr space, so Spaces leaves them alone.
- Open windows survive `hc server restart` and Hyprland restarts; `space restore` reattaches to live terminals and skips ones that have exited.
- To turn it off again, take the `wrapper` line out of `config.toml` and run `systemctl --user disable --now space-herdr` (or `just herdr-uninstall` if built from source).

## Remote machines

Because `herdr-core` manages remote SSH machines (`hc machine`), `space-herdr` exposes them as collapsible groups in the Spaces sidebar automatically:

1. Expand the sidebar and click the globe at the right of its search, choose **Herdr**, and **Add** a host discovered from `~/.ssh/config` (or type an SSH target such as `user@vps`). Or add it from the command line (pass `--install` to copy `hc` there automatically):

```sh
space herdr machine add --install vps
```

2. Each configured machine appears in the sidebar under its own collapsible group (`herdr.<name>`) with an online indicator, a `+` button to start a new space there (or run `space herdr new vps`), and a right-click menu (**Log in** when SSH needs authentication again, and **Remove host**).

3. Opening new tabs or splits inside a remote machine's space (`Super+T`, `Super+Enter`) routes to that machine automatically, inheriting its remote working directory.

To start a space in a particular folder on the machine, pass `--dir`: `space herdr new vps --dir ~/code/app`. With `--json`, it prints the new space's `id`, `tab` and `terminal`.

To run a command on a machine, as a script would, use `space herdr exec vps --cwd ~/code/app -- git status`. It exits with the command's code. Each remote space's `meta.exec` holds the start of that command (`["space", "herdr", "exec", "vps"]`), so a script can run something where a space lives without knowing which machine it's on (see [`meta.exec`](../internals/session-providers.md#running-commands-where-a-space-lives-metaexec)).

To list or remove machines from the command line:

```sh
space herdr machine ls
space herdr machine rm vps
```

For CLI options and implementation details, see [`space-herdr`](../../sessions/herdr/README.md).
