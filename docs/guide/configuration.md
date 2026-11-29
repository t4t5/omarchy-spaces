# Configuration

Spaces works without a config. To change something, make `~/.config/omarchy-spaces/config.toml`, with only the settings you want. These are all of them, as they are by default:

```toml
[restore]
auto = true       # open your spaces again after you log out or restart; `space restore` always does
agents = true     # with the agents' conversations that were in their terminals
browsers = true   # with your browser's windows; false also stops saving the pages you have open

[sounds]
enabled = false   # play a sound when an agent starts waiting for you, or finishes while you aren't looking
# done = "~/ding.oga"      # your own sounds, in place of the ones it comes with;
# waiting = "~/dong.oga"   # a relative path is from the config's folder

[sessions]
provider = "local" # "local" (default) runs shells via `space shell`; or any `space-session-<name>`
```

Changes count at once. A setting Spaces doesn't know gets a warning, and the others still count.

See [Restoring your spaces](restore.md) and [Agent status](agent-status.md) for what these do.

## Terminal

Spaces opens the terminal you chose in Omarchy (`omarchy default terminal`).

Each Ghostty window gets a process of its own: from one process, Hyprland couldn't open it on the tab it's for. Other terminals have to open a process per window too, so use `foot` rather than `footclient`.

## Session providers

By default (`provider = "local"`), Spaces runs shells directly via `space shell` with a zero-daemon PTY proxy for universal OSC 7501 status. Setting `provider = "<name>"` delegates terminal sessions to a `space-session-<name>` executable, attaching desktop windows via `space attach --provider <name> --close-on-hangup`.

Spaces looks up `space-session-<name>` beside the `space` binary first, then on `PATH`, then in `~/.local/libexec/omarchy-spaces/`. If the configured provider isn't installed or its daemon isn't reachable, Spaces warns and opens a local terminal instead so you're never locked out.

With an external provider, closing a desktop terminal window (`Super+W`, `space tab close`, or `exit`) tears down its terminal on the provider, while on a Hyprland restart or logout open terminals survive on the provider so `space restore` re-attaches straight back to them. `space rename`, `space tab rename`, `space close`, `space tab send`, `space window send`, and `space window tab` stay in sync with the provider, and `space watch` reconciles both ways: reaping orphaned provider terminals after a grace period if a desktop window was killed abnormally, syncing raw Hyprland drags, and silently adopting live terminals started elsewhere without stealing focus.

See [Session provider protocol](../internals/session-providers.md) if you want to build your own `space-session-<name>` provider (using `sessions/sdk` in Rust or any other language).
