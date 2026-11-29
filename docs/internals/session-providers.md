# Session provider protocol

Spaces delegates persistent or remote terminal sessions to external executables named `space-session-<name>`. Core Spaces never learns any daemon's native model — it speaks only Spaces' own concepts (`space_id`, `space_label`, `tab`, `tab_label`, `tab_peers`, `dir`, `command`) plus one opaque `token` string per terminal window.

Commands only call `open` (and `alive` during `space restore`) synchronously. All ongoing renames, moves, and close-backstop updates flow from the reconciler in `space watch`, so keybindings and `hold_tabs()` never block on a remote daemon.

## Lookup order

When `[sessions] provider = "<name>"` is configured (or `--provider <name>` is passed to `space attach`), Spaces looks for an executable named `space-session-<name>` in:

1. The directory containing the running `space` binary
2. `$PATH`
3. `~/.local/libexec/omarchy-spaces/` (overridable via `SPACES_LIBEXEC_DIR`)

Provider names must be lowercase ASCII alphanumeric, `-`, or `_`. `local` is reserved for the built-in zero-daemon `space shell` provider.

## Subcommands

A provider executable implements up to three subcommands. Rust providers can use the `space-session` crate in `sessions/sdk/`, which provides the `Provider` trait, CLI dispatcher (`run_cli`), wire types, `attached/<pid>.json` helpers, and raw-TTY / signal self-pipe utilities.

### `space-session-<name> rpc`

Reads one JSON request line from stdin and prints one JSON response line to stdout:

```json
{"version": 1, "method": "open", "params": {...}}
```

```json
{"ok": true, "result": {...}}
{"ok": false, "error": "human-readable error"}
```

Methods:

| Method | Required | Params | Result |
|---|---|---|---|
| `open` | Yes | `{ space_id, space_label, tab?, tab_label?, tab_peers?, dir, command, env }` | `{ token }` |
| `alive` | Yes | `{ token }` | `bool` |
| `list` | Yes | `{}` | `[{ token, label? }]` |
| `space_rename` | Optional | `{ space_id, label?, tokens? }` | `{}` |
| `tab_rename` | Optional | `{ space_id, tab, label?, tokens }` | `{}` |
| `place` | Optional | `{ token, space_id, space_label, tab?, tab_label?, tab_peers? }` | `{}` |
| `close` | Optional | `{ token }` | `{}` |

Optional methods may return `{"ok": false, "error": "unknown RPC method '...'"}`; Spaces treats that as a no-op. `space_rename` and `tab_rename` include the sorted live `tokens` from that provider currently in the space or tab so flat providers without a native container model can act on them without maintaining a sidecar map.

`open` and `place` share a `Placement` shape (`space_id`, `space_label`, optional `tab` slot hint, optional `tab_label`, and `tab_peers`). Tabs are identified by membership (`tab_peers`: sorted tokens of the other items from the same provider sharing that tab; omitted or empty means a tab of its own), not by `tab` number. `place` is declarative and idempotent: if the item is already in `space_id` and alone on its tab when `tab_peers` is empty, or already sharing its tab with those peers, do nothing; ignore any peer not yet at the destination so multi-item moves converge in any order.

`close` must be idempotent when the item is already gone, and should remove its enclosing tab/space container if that was its last item.

### `space-session-<name> attach [--close-on-hangup] [TOKEN]`

Executed directly via `exec` by `space attach` so the provider owns the terminal TTY with no wrapper process.

- When `--close-on-hangup` is set and the outer window closes (`SIGHUP`/`SIGTERM`/TTY EOF), the provider should tear down the item (and its container if empty) if Hyprland is still running and the machine is not shutting down (`space_session::should_close_on_hangup()`), and detach otherwise so sessions survive Hyprland restarts and logouts.
- While attached, the client writes ephemeral runtime state atomically to `$XDG_RUNTIME_DIR/omarchy-spaces/attached/<pid>.json` and removes it on exit:

```json
{
  "version": 1,
  "pid": 12345,
  "started": "987654",
  "handle": { "provider": "myprovider", "token": "tok:1" },
  "child_pid": 23456,
  "foreground_pid": 23457,
  "folder": "/home/user/project",
  "program": "claude",
  "status": "working",
  "status_rev": 4,
  "close_on_hangup": true
}
```

`started` is field 22 (start time in clock ticks) of `/proc/<pid>/stat`, preventing recycled PIDs from reading stale state. `status` accepts normalized Spaces status words (`working`, `waiting`, `done`, `idle`); bumping `status_rev` lets repeated `done` reports start a new unseen turn. Set `close_on_hangup` to `true` when `attach` was invoked with `--close-on-hangup` and wants Spaces' watch reconciler to reap orphaned items if the outer window is killed abnormally; when `false` or omitted, closing or detaching the window suppresses re-adoption without calling `close`.

### `space-session-<name> watch` (optional)

A long-lived process supervised by the primary `space watch` whenever the provider is configured or has attached windows. Prints one JSON event per line to stdout:

```json
{"event": "up", "token": "tok:1", "space_id": "s1", "same_space_as": null, "space_label": "demo", "tab": 1, "tab_label": null, "tab_peers": ["tok:2"], "dir": "/home/user/demo", "detached": false}
{"event": "down", "token": "tok:1"}
{"event": "ready"}
```

- Emit `up` for every currently live item on connect, followed by `ready`, then stream incremental `up` and `down` events.
- Set `"detached": true` on `up` (optional, defaults to `false`) for live background items that Spaces should not auto-adopt onto the desktop. Spaces also persists desktop-detached (`close_on_hangup: false`) handles in `$XDG_RUNTIME_DIR/omarchy-spaces/detached.json` so `space watch` restarts don't re-adopt them even for providers that don't track `detached`.
- If a provider does not support `watch`, exit with an error containing `watch is not supported` or `unknown command 'watch'`; Spaces disables inbound adoption for that provider without retrying.
- When `space watch` stops supervising a provider, it sends `SIGTERM` before `SIGKILL` so `watch` can disconnect cleanly from its daemon.
