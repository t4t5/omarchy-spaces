# Session companions

Spaces stays a small compositor-level window grouper rather than embedding session-daemon state machines or RPC protocols. Remote and multiplexed workflows (such as Rex, Herdr, tmux, or SSH) integrate as independent companions built purely on Spaces' public CLI, `space events`, `space meta`, and ephemeral per-window state files.

A single space can freely mix browsers, local terminals, and one or more remote or multiplexed sessions. Companions are supervised outside Spaces (for example with a `systemd --user` unit tied to `graphical-session.target`).

## Launching companion terminals (`--exec` and `--beside`)

`space new`, `space tab new`, and `space terminal` all accept `--exec -- <cmd...>`:

```sh
space new --silent --json --exec -- space-rex attach hal-1:pane-1
space tab new -s s1 --silent --json --exec -- space-rex attach hal-1:pane-2
space terminal --beside 0x55a4c1d0 --silent --json --exec -- space-rex attach hal-1:pane-3
```

Rather than bypassing `space shell`, `--exec` runs `<cmd...>` directly inside `space shell --exec`'s transparent PTY proxy (`src/pty.rs`) and exits when the command finishes so the terminal window closes cleanly instead of dropping into `$SHELL`.

- **Live agent status for free:** OSC 7501 passes straight through the PTY byte stream (including over SSH and `hc attach`), so companions need no status-parsing code. For server-side or reconnect status updates, companions can write OSC 7501 to stdout or call `space status set <state> -w <addr>`.
- **Targeting splits safely:** `space terminal --beside <window>` opens the terminal on the same tab as a Hyprland window address (`0x...`) rather than a tab id, because tab ids change when `space renumber` runs while window addresses stay stable for the lifetime of the window. Hyprland decides where on the tab it goes: next to that window when its tab is on screen and `--silent` isn't set (Spaces focuses the window first), otherwise next to whichever window was last focused on that tab. Passing `--silent` opens it without stealing focus.
- **Local launch directory:** Launching a desktop terminal emulator always uses an existing local directory (`$HOME` when a space's stored folder is a non-local remote path).
- **Default shell hook (`config.toml`):** Users who want every `space new`, `space tab new`, `space terminal`, and bar/sidebar `+` button to run through a companion without changing keybindings can set `shell = ["space-rex", "shell"]` in `~/.config/omarchy-spaces/config.toml`. `space shell` resolves the program next to `space` or on `PATH` (falling back to `$SHELL` if missing), keeps `SPACE_ID`, `cwd`, and any `SPACES_RUN` argv, and skips the hook on `--exec` and agent conversation restores.

## Window self-reporting (`attached/<pid>.json`)

Any process running in a terminal (`space-rex attach`, `space-herdr attach`, or an `ssh` wrapper) can atomically write its runtime state to `$XDG_RUNTIME_DIR/omarchy-spaces/attached/<pid>.json` and remove it on exit:

```json
{
  "version": 1,
  "pid": 12345,
  "started": "987654",
  "session": { "provider": "rex", "token": "hal-1:pane-1" },
  "child_pid": 23456,
  "foreground_pid": 23457,
  "folder": "/srv/remote-api/src",
  "checkout": "/srv/remote-api",
  "program": "claude",
  "restore": ["/usr/bin/space-rex", "attach", "hal-1:pane-1"]
}
```

- `started` is field 22 (process start time in clock ticks) of `/proc/<pid>/stat`. Spaces verifies `pid` and `started` before trusting the file, preventing recycled PIDs from reading stale state.
- `session` (`{ provider, token }`) is optional and opaque to Spaces. When present, Spaces exposes it as `session` on the terminal in `space ls --json`, `space window ls --json`, and `space events`.
- `folder`, `checkout`, and `program` override `/proc` probing for tab labels and space names. When `checkout` is set, Spaces names the space after `checkout` directly without probing `.git` locally.
- A space's own folder is where its new local terminals open, so a remote `folder` never replaces a local one. Spaces takes the space's folder from the terminal the space follows when that terminal's folder is on this computer (any plain shell, or a companion terminal whose `folder` exists locally, such as a local multiplexer's), else from its first local terminal. A remote session's `checkout` (or `folder`) fills in only while the space has no local folder, so a remote-only space keeps its name.
- `child_pid` and `foreground_pid` are optional hints for local multiplexers so `space current` / `space status --pid` (`child_pid`) and built-in agent adapters (`foreground_pid`) still match the outer window.
- `restore` is an optional non-empty command argv (no shell parsing) telling `space restore` how to bring the window back. Give its program as an absolute path (see below).

## Self-declared restore (`restore` argv)

When a live window declares `"restore": ["/usr/bin/space-rex", "attach", "hal-1:pane-1"]`, Spaces persists that argv alongside the window in `session.json`. On `space restore`, Spaces replays it under `space shell --exec` in the window's original space, tab, split tree, monitor, and floating geometry, with zero provider RPCs or liveness checks.

The attach program owns what happens next:

- **Pane closed elsewhere while the laptop was off:** exit immediately. `space shell --exec` signals early exit so `space restore` doesn't stall waiting for a window to map, and `space restore` filters closed windows before arranging splits so remaining panes cleanly take the room.
- **Server offline or network still coming up on boot:** stay open showing a reconnecting state so the window, split layout, and session handle stay intact until connectivity returns.

Write the program as an absolute path, such as `std::env::current_exe()` in Rust. `space restore` starts it with Hyprland's `PATH`, which often lacks `~/.local/bin`, and a command that can't start closes its window at once, just as an attach for a pane that's gone would, so the session would silently not come back.

## Closing a session when its window closes

Spaces never closes companion sessions itself: whether closing a window ends its remote pane is the companion's decision. Get it wrong during a logout or a Hyprland restart and a remote agent is killed with nothing to undo it, so prefer this pattern:

1. On `SIGHUP` (the window closed), the attach client always detaches, leaving the remote pane running.
2. The long-running companion, which follows `space ls --json` or `space events`, notices that no window shows the pane's `session` any more.
3. After a few seconds, if Hyprland is still running (`space_session::hyprland_alive()`), the machine isn't shutting down (`space_session::shutting_down()`), and still no window shows the pane, the companion closes it on the server.

On a logout or a Hyprland restart, either the companion stops with the graphical session or Hyprland is gone by the time the delay is up, so the panes survive. `space_session::should_close_on_hangup()` is a quicker check an attach client can make by itself (it waits 50 ms, then asks whether Hyprland still answers), but it's a guess made while the session may be ending, so use it only for panes that are cheap to lose.

## Watching changes (`space events`)

Companions subscribe to `space events` to observe live state over a single persistent stream:

- `space.changed` includes `"terminals"` in `changed` whenever any of a space's terminals changes: one appears, disappears or moves to another tab, or its `session`, folder, program or status changes—even when the total window count stays the same.
- Track splits and tabs by membership rather than tab slot number: `space renumber` shifts tab ids (`s1:2` → `s1:1`) whenever an earlier tab closes, so group `space.terminals` that share the same `tab` value in a snapshot instead of keying remote tabs by slot.
- Combined with `space.created`, `space.removed`, `space.changed` (`label`, `meta`), and `tab.changed`, a companion can reconcile remote sessions, mirror renames, or adopt panes created on another device using `space tab new --silent --exec` and `space terminal --beside <addr> --silent --exec`.
- Wait for a restore before adopting panes. While `space restore` runs, the panes its saved `restore` commands are reattaching aren't on screen yet, so a companion that adopts them then opens each a second time. When the `space events` snapshot says `"restoring": true`, hold off until `restore.finished`. At login, `space watch` also reports `"restoring": true` right from startup whenever a saved session is waiting and `[restore] auto` is enabled, so companions that connect before the plugin launches `space restore --auto` wait too (clearing automatically if no restore starts within 30 seconds). Write `attached/<pid>.json` at attach startup before connecting to your server, so `space watch`'s final refresh before `restore.finished` already sees each restored terminal's `session`.
- Store companion-specific links (such as a remote session id) on a space with `space meta set <key> <value>`; Spaces persists `meta` across restarts and exposes it in `space ls --json`, `space events`, and sidebar QML widgets.

## Rust helper crate (`sessions/sdk`)

Rust companions can depend on the `space-session` crate in `sessions/sdk/`, which provides the low-level building blocks without prescribing any daemon protocol:

- `Handle` and `AttachedState` types with `ATTACHED_STATE_VERSION`
- `attached_dir()`, `write_attached_state()`, `read_attached_state()`, `StateGuard`, and `process_started()`
- `hyprland_alive()`, `shutting_down()`, and `should_close_on_hangup()`, to tell a `Super+W` window close from a Hyprland restart or a shutdown (see [Closing a session when its window closes](#closing-a-session-when-its-window-closes))
- `RawGuard`, `WinchPipe`, `HupPipe`, `ExitReason`, `get_winsize()`, and `write_all_fd()` for raw-TTY attach loops
