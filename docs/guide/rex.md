# Rex

With [Rex](https://superlogical.com), every terminal you open in a space also lives in a session, so you can pick it up from your phone and carry on where you left off.

## 1. Install Rex

```sh
curl -fsSL https://pkgs.superlogical.com/rex/install.sh | sh
```

See [Rex's install docs](https://www.superlogical.com/rex/docs/linux/installation).

## 2. Start the server

```sh
rex server install
```

## 3. Turn on Tailscale

Rex comes with Tailscale built in, so your other devices can reach it from anywhere:

```sh
rex server tailscale on
rex server status
```

Open the sign-in link it shows and log in with your Tailscale account. If there's no link yet, give it a few seconds and run `rex server tailscale login`. Once you're in, `rex server status` shows the server's `https://rex.<your-tailnet>.ts.net` address.

Your tailnet needs MagicDNS and HTTPS certificates turned on. They're under DNS in the [Tailscale admin console](https://login.tailscale.com/admin/dns).

## 4. Pair your phone

```sh
rex server tailscale pair
```

Scan the QR code with Rex on your other device. That device has to be on the same tailnet.

## 5. Hook up Spaces

Add this to `~/.config/omarchy-spaces/config.toml`:

```toml
[terminal]
wrapper = ["space", "rex", "shell"]
```

Then start the session provider that keeps Spaces and Rex in sync:

```sh
systemctl --user enable --now space-rex
```

That's it! Open a new terminal with `space terminal` (or bind `spaces.terminal()` to `Super+Enter`, as in [Keys](keys.md)). It now runs in a Rex session named after its space, and you'll see it in Rex on your phone. Splits on the same tab share a Rex window, and closing a terminal closes it in Rex too.

To check it from the command line, run `space rex ls`.

## Good to know

- Terminals you already had open stay as they are. Only new ones go through Rex.
- If Rex isn't running, new terminals just open your normal shell.
- Want a plain terminal for once? `space terminal --exec -- "$SHELL"`
- Links a program opens through Rex (Rex sets `BROWSER=rex-open` in its terminals), and `rex open` itself, open on this computer, from the terminal window they were run in.
- To turn it off again, take the `wrapper` line out and run `systemctl --user disable --now space-rex`.

For the details of how Spaces and Rex keep in step, see [`space-rex`](../../sessions/rex/README.md).

## Keep Tailscale on after restarts

`rex server tailscale on` only lasts until the Rex server restarts. To have the server turn Tailscale on every time it starts:

```sh
mkdir -p ~/.config/systemd/user/rex.service.d
printf '[Service]\nExecStart=\nExecStart=%s server run --log-format text --tailscale\n' "$(command -v rex)" > ~/.config/systemd/user/rex.service.d/tailscale.conf
systemctl --user daemon-reload
```

## Remote hosts

You can connect to Rex servers running on other computers over SSH (`ssh://`) and have them show up as collapsible host groups in the Spaces sidebar. A VPS, a Mac mini, a box at home: what runs there keeps going while your laptop sleeps.

1. Make sure passwordless SSH works to the remote host (e.g. `ssh hal-1`) and that `rex` is installed and running there (`rex server install`).
2. Expand the sidebar and click the globe at the right of its search, then **Add** one of the hosts Rex found in your `~/.ssh/config`, or type how ssh reaches it (such as `user@host`). If ssh needs something from you first, such as a password or accepting a new host key, the dialog says what to run in a terminal. Or add it from the command line:

```sh
space rex host add hal-1
```

You can also pass a full endpoint such as `user@hal-1:2222`, `ssh://hal-1/run/user/1000/rex/server.sock`, or `tcp://10.0.0.5:7297`. The host is named after the endpoint's host part (`hal-1` for `user@hal-1:2222`) unless you pass `--name`, and you can customize `--label`, `--icon`, `--no-adopt`, or `--no-close`. `--check` only adds it once ssh gets in without asking anything and Rex answers there, as the sidebar adds hosts. Hosts are saved in `~/.config/omarchy-spaces/rex.toml` and picked up live by `space-rex.service`.

Once connected, existing Rex sessions on `hal-1` appear in the sidebar under a collapsible **hal-1** group with an online indicator and a `+` button to start a new space there (or run `space rex new hal-1`). Opening new tabs or splits inside a remote space (`Super+T`, `Super+Enter`) automatically creates them on that host.

To start a space in a particular folder on the host, pass `--dir`: `space rex new hal-1 --dir ~/code/app`. With `--json`, it prints the new space's `id`, `tab`, `session` and `block`.

To run a command on a host, as a script would, use `space rex exec hal-1 --cwd ~/code/app -- git status`. It runs over the host's ssh login and exits with the command's code; a host reached over `tcp://` can't run commands. Each remote space's `meta.exec` holds the start of that command (`["space", "rex", "exec", "hal-1"]`), so a script can run something where a space lives without knowing which host it's on (see [`meta.exec`](../internals/session-providers.md#running-commands-where-a-space-lives-metaexec)).

`rex open`, and a program on the host that opens a link (such as a CLI's sign-in page), opens it in your laptop's browser. A host can open only `http`, `https` and `mailto` links, not files.

Everything that connects to a host over ssh shares one login: the daemon and every terminal on it reuse a single background ssh connection. When several connect at once, after your laptop wakes for example, only the first one logs in and the rest wait for it. If your ssh agent asks before each use of a key, as 1Password does, that's one prompt rather than one per terminal.

If you deny that prompt, or ssh needs a passphrase or a new host key, the host shows **can't log in** and nothing asks again by itself. Its terminals say so and wait. To try again, press Enter in one of them, open a new tab or space on the host, right-click its group header and pick **Log in**, or run `space rex host login hal-1`. Everything then reconnects through that login. Set `REX_SSH_MULTIPLEX=0` to have every connection log in on its own instead.

To remove one, right-click its group header and pick **Remove host**. To list or remove configured hosts from the command line:

```sh
space rex host ls
space rex host rm hal-1
```
