# Session providers

Spaces stays a small compositor-level window grouper rather than embedding session-daemon state machines or RPC protocols. Remote and multiplexed workflows (such as Rex, Herdr, tmux, or SSH) integrate as independent session providers built purely on Spaces' public CLI, `space events`, `space meta`, standard terminal protocols (OSC 7501, OSC 7577, OSC 7), and ephemeral per-window report files.

A single space can freely mix browsers, local terminals, and one or more remote or multiplexed sessions. Providers are supervised outside Spaces (for example with a `systemd --user` unit tied to `graphical-session.target`).

## Launching provider terminals (`--exec`, `--beside`, and `[terminal] wrapper`)

`space new`, `space tab new`, and `space terminal` all accept `--exec -- <cmd...>`:

```sh
space new --silent --json --exec -- space-rex attach hal-1:pane-1
space tab new -s s1 --silent --json --exec -- space-rex attach hal-1:pane-2
space terminal --beside 0x55a4c1d0 --silent --json --exec -- space-rex attach hal-1:pane-3
```

Every terminal Spaces opens runs through the hidden `space shell [--in-shell] [-- argv...]` terminal adapter (`src/pty.rs`), which wraps the child in a transparent PTY proxy:

- **Direct commands (`--exec`):** runs `<cmd...>` directly as the terminal's first process and exits when the command finishes so the window closes cleanly instead of dropping into `$SHELL`. Never invokes `[terminal] wrapper`.
- **`[terminal] wrapper` (`config.toml`):** a command array that the user's shell runs through, found next to `space` or on `PATH`, such as `["space", "rex", "shell"]` or `["ssh", "-t", "hal-1"]`. It follows the convention of `ssh`, `distrobox enter` and similar environment wrappers: with no arguments it starts the user's shell its own way (a Rex block uses the Rex server's default shell), and with `-- <argv...>`, for a command given without `--exec`, it runs that command in that shell, leaving the shell behind. `["space", "<provider>", ...]` resolves `space-<provider>` directly, so a missing provider warns and falls back to `$SHELL`.
- **External subcommands (`space <name>`):** unknown `space` subcommands dispatch to `space-<name>` next to `space` or on `PATH` (for example `space rex ls` → `space-rex ls`), so providers stay separate binaries without feeling like separate CLIs.
- **Standard terminal protocols for free:** OSC 7501 (agent status), OSC 7577 (program resume), and local-host OSC 7 (working directory) are handled by the adapter across Foot, Ghostty, Alacritty, Kitty, and SSH. Providers that start nested terminals (such as a Rex block or Herdr pane) should not forward `OSC7577_TOKEN` into those inner terminals; the attach process reports its own resume command to the adapter.
- **Targeting splits safely:** `space terminal --beside <window>` opens the terminal on the same tab as a Hyprland window address (`0x...`) rather than a tab id, because tab ids change when `space renumber` runs while window addresses stay stable for the lifetime of the window. Hyprland decides where on the tab it goes: next to that window when its tab is on screen and `--silent` isn't set (Spaces focuses the window first), otherwise next to whichever window was last focused on that tab. Passing `--silent` opens it without stealing focus.
- **Local launch directory:** launching a desktop terminal emulator always uses an existing local directory (`$HOME` when a space's stored folder is a non-local remote path).

## Window reports (`windows/<pid>.json`)

Any live window process—a non-terminal window, the `space shell` adapter, or an attach client inside a terminal (`space-rex attach`, `space-herdr attach`, an `ssh` wrapper)—can atomically write its runtime report to `$XDG_RUNTIME_DIR/omarchy-spaces/windows/<pid>.json` (mode `0600`) and remove it on exit:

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
  "remote": true,
  "restore": { "argv": ["/usr/bin/space-rex", "--server", "hal-1", "attach", "block:b1"] }
}
```

- `started` is field 22 (process start time in clock ticks) of `/proc/<pid>/stat`. Spaces verifies `pid` and `started` before trusting the file, preventing recycled PIDs from reading stale reports.
- **How reports combine:** a window's reports are collected along its process tree from outermost to innermost (the window's own process when single-window, the `space shell` adapter, and processes inside the adapter). `restore` comes from the outermost report that sets one (so the adapter's accepted OSC 7577 record wins over an inner file, and an inner `restore` still counts when the adapter has none). Every other field comes from the innermost report that sets it, falling back to `/proc`.
- `remote` (`true` when the process runs on another computer) tells Spaces that `folder` and `checkout` are remote paths even if the same path happens to exist locally (such as `/home/user`), and prevents local `/proc` probing on `child_pid` or `foreground_pid`.
- `session` (`{ provider, token }`) is optional and opaque to Spaces. When present, Spaces exposes it as `session` on the window in `space ls --json` (`space.windows`), `space window ls --json`, and `space events`.
- `folder`, `checkout`, and `program` override `/proc` probing for tab labels and space names. When `checkout` is set, Spaces names the space after `checkout` directly without probing `.git` locally.
- A space's own folder is where its new local terminals open, so a remote `folder` (including remote-host OSC 7) never replaces a local one. Spaces takes the space's folder from the terminal the space follows when that terminal's folder is on this computer, else from its first local terminal. A remote session's `checkout` (or `folder`) fills in only while the space has no local folder, so a remote-only space keeps its name.
- `child_pid` and `foreground_pid` are optional hints for local multiplexers so `space current` / `space status --pid` (`child_pid`) and built-in agent adapters (`foreground_pid`) still match the outer window.
- `restore` is optional and tells `space restore` how to bring the window back: `{ argv, in_shell, cwd }`. `argv` is the command, run without shell parsing; give its program as an absolute path (see below). `in_shell` (default `false`) runs it as the foreground job of the user's shell, leaving the shell when it ends, rather than as the terminal's only process. `cwd` is the directory it needs: when that's gone by `space restore`, the window comes back without the command. A `restore` that isn't this shape, or has an empty `argv`, is ignored, and the rest of the report still counts.

## Program resume (OSC 7577 and `restore`)

Providers and terminal programs can declare how to resume themselves in either of two ways:

1. **OSC 7577 (standard Program Resume Protocol):** `space shell` mints a per-terminal cryptographic `OSC7577_TOKEN` (except when running as root), verifies the SHA-256 `mac`, ±60s `time` window, replay monotonicity, same-user PID ancestry, and start time, and writes accepted records into the adapter's `windows/<pid>.json`. Ancestor records beat descendant records, and a record clears 2 seconds after its owner exits unless the terminal itself is ending.
2. **Report file (`windows/<pid>.json`):** write `restore` directly in the report file with no signing required (also works in terminals that don't run under `space shell`).

When a live terminal has a `restore` command, Spaces persists it in `session.json` (taking precedence over built-in per-agent conversation detection, which stays as a fallback). On `space restore`, Spaces replays `restore` under `space shell` (or `space shell --in-shell` when its owner wasn't the first process) in the window's original space, tab, split tree, monitor, and floating geometry, with zero provider RPCs or liveness checks. If its `cwd` was set and no longer exists, or if running as root, the command is not resumed.

The attach program owns what happens next:

- **Pane closed elsewhere while the laptop was off:** exit immediately. `space shell` signals early exit so `space restore` doesn't stall waiting for a window to map, and `space restore` filters closed windows before arranging splits so remaining panes cleanly take the room.
- **Server offline or network still coming up on boot:** stay open showing a reconnecting state so the window, split layout, and session handle stay intact until connectivity returns.
- **Leave out `cwd` for remote attach clients:** an attach client's own working directory is `$HOME`, and reporting a remote path as OSC 7577 `cwd` would cause `space restore` to drop the window because that directory doesn't exist locally.

Write the program as an absolute path, such as `std::env::current_exe()` in Rust. `space restore` starts it with Hyprland's `PATH`, which often lacks `~/.local/bin`, and a command that can't start closes its window at once.

## Closing a session when its window closes

Spaces never closes a provider's sessions itself: whether closing a window ends its remote pane is the provider's decision. Get it wrong during a logout or a Hyprland restart and a remote agent is killed with nothing to undo it, so prefer this pattern:

1. On `SIGHUP` (the window closed), the attach client always detaches without sending OSC 7577 `clear=1`, leaving the remote pane running.
2. The long-running provider watches `space events` and checks live `windows/*.json` reports (`space_session::list_live_reports()`). A block is still on screen while any live report with a valid PID and start time has it as its `session`—even if the window was moved to a Hyprland special workspace like the scratchpad, which `space events` omits.
3. After a brief debounce, if Hyprland is still running (`space_session::hyprland_alive()`), the machine isn't shutting down (`space_session::shutting_down()`), and still no live report or window shows the pane, the provider closes it on the server.

On a logout or a Hyprland restart, either the provider stops with the graphical session or Hyprland is gone by the time the delay is up, so the panes survive. `space_session::should_close_on_hangup()` is a quicker check an attach client can make by itself (it waits 50 ms, then asks whether Hyprland still answers), but it's a guess made while the session may be ending, so use it only for panes that are cheap to lose.

## Watching changes (`space events`)

Providers subscribe to `space events` to observe live state over a single persistent stream:

- `space.changed` includes `"windows"` whenever any window in a space changes (`address`, `tab`, `class`, `session`, or its `terminal`'s folder, program, or label), even when the number of windows stays the same. Window titles and agent statuses don't emit it: statuses have `status.changed`.
- Track splits and tabs by membership rather than tab slot number: `space renumber` shifts tab ids (`s1:2` → `s1:1`) whenever an earlier tab closes, so group `space.windows` that share the same `tab` value in a snapshot instead of keying remote tabs by slot.
- Combined with `space.created`, `space.removed`, `space.changed` (`label`, `meta`), and `tab.changed`, a provider can reconcile remote sessions, mirror renames, or adopt panes created on another device using `space tab new --silent --exec` and `space terminal --beside <addr> --silent --exec`.
- Wait for a restore before adopting panes. While `space restore` runs, the panes its saved `restore` commands are reattaching aren't on screen yet, so a provider that adopts them then opens each a second time. When the `space events` snapshot says `"restoring": true`, hold off until `restore.finished`. At login, `space watch` also reports `"restoring": true` right from startup whenever a saved session is waiting and `[restore] enabled` is on, so providers that connect before the plugin launches `space restore --auto` wait too (clearing automatically if no restore starts within 30 seconds). Write `windows/<pid>.json` at attach startup before connecting to your server, so `space watch`'s final refresh before `restore.finished` already sees each restored window's `session`.
- Store provider-specific links (such as `rex.session` or `herdr.space`) on a space with `space meta set <key> <value>`; Spaces persists `meta` across restarts and exposes it in `space ls --json`, `space events`, and sidebar QML widgets.

## Sidebar groups (`groups/<id>.json` and `meta.group`)

Providers that manage remote machines or separate clusters of spaces can group them in the sidebar without teaching Spaces what they are:

1. Tag each space in a group with `space meta set -s <space> group <id>`.
2. Atomically write an ephemeral group file at `$XDG_RUNTIME_DIR/omarchy-spaces/groups/<id>.json` (mode `0600`) using `space_session::write_group_report`:

```json
{
  "version": 1,
  "id": "rex.hal-1",
  "label": "HAL-1",
  "icon": "󰒋",
  "online": true,
  "status": "connected",
  "new_command": ["/usr/bin/space-rex", "new", "hal-1"],
  "actions": [
    { "label": "Remove host", "icon": "󰆴", "command": ["/usr/bin/space-rex", "host", "rm", "hal-1"] }
  ],
  "pid": 12345,
  "started": "987654"
}
```

A group's id is its provider's id, a dot and the group's name within that provider, such as `rex.hal-1` (`space_session::group_id`, or `GroupReport::new("rex", "hal-1")`). The provider's id is the one it writes `providers/<id>.json` under: ASCII letters and digits, then `-` and `_` too, so the id splits at its first dot. Each provider owns its own groups, so two providers reaching the same machine show two groups rather than writing over each other's file, and one stopping never takes away the other's. Spaces doesn't read group files whose id has no provider, and a header's label defaults to the name (`hal-1`).

When any group file exists (or any space has `meta.group`), the sidebar groups ungrouped spaces under **This computer** and each group under a collapsible header with its icon, online/offline indicator, `+` action (`new_command`), and a right-click menu of the group's `actions` (each a `label`, a `command` Spaces runs when it's picked, and an optional `icon`). If `pid` and `started` are set, `space watch` automatically prunes the group file if the provider exits.

Spaces keeps each group's spaces together in its one order (this computer's, then reported groups by `order`, label and id, then unreported groups by id), so `space next`, `space prev` and `space go --nth` walk the spaces as the sidebar shows them. The sidebar only adds headers where the group changes; it never reorders spaces itself. See [Order](../guide/cli.md#order).

The sidebar's own **Move to group…** picker and drag-and-drop moves only move local spaces among local groups (`This computer`, unprefixed group ids, and `local.*`); provider groups (`<provider>.<name>`) are never offered as local destinations, and provider-owned spaces (identified by a provider group or remote provider metadata such as `rex.host`, `herdr.machine`, or remote `meta.exec`, even while that provider is missing or offline) have no **Move to group** action and can only reorder within their own group. These moves change only the space's `meta.group` (or remove it for **This computer**); they never edit or create `groups/<id>.json` files, provider metadata, or remote sessions. New sidebar groups use `local.<name>` metadata ids. A `+` on a local group without `new_command` creates a local space (`space new --silent --json`), sets its `meta.group`, then goes to it; a provider group only runs its reported `new_command`, and keeps `+` disabled when it has none or is reported offline, rather than creating a local space there. Likewise, picking a space for `space tab send`/`space window send` in the plugin's Move picker, or dropping a dragged window on a sidebar row, only offers spaces on the same host: local-to-local across local groups, or the same provider host, never across the local/remote boundary or between hosts. The CLI commands themselves keep their existing semantics.

## Running commands where a space lives (`meta.exec`)

A script that works on a space's folder, such as one that reads its git branch or adds a worktree, has to run there: on this computer, or on the machine a remote space is on. Rather than each script learning every provider's hosts and how to reach them, a provider tags each remote space with `meta.exec`, the start of a command that runs one there:

```json
{ "exec": ["space", "rex", "exec", "hal-1"] }
```

A script adds `--cwd <dir>` if it likes, then `--` and the command, and runs that. Without `meta.exec`, the space is on this computer, and the script runs the command itself:

```sh
exec_prefix=$(space meta get -s "$SPACE_ID" exec 2>/dev/null | jq -r '.[]?')
mapfile -t prefix <<<"$exec_prefix"
if [[ -n $exec_prefix ]]; then
  "${prefix[@]}" --cwd "$SPACE_DIR" -- git rev-parse --abbrev-ref HEAD
else
  git -C "$SPACE_DIR" rev-parse --abbrev-ref HEAD
fi
```

What a provider's command must do:

- Take `[--cwd <dir>] -- <cmd...>` after the prefix. `<dir>` is a path on that machine, and without it the command runs in that machine's home.
- Run `<cmd...>` as given, without a shell, with its stdin closed. Its stdout and stderr come through as they are.
- Exit with the command's exit code, or fail before running it, saying why.

Spaces never reads `meta.exec`: it's a convention between providers and scripts. `space herdr exec` runs the command through `hc exec`, which ends it after 10 minutes, and `space rex exec` runs it over the host's ssh login.

## Adding hosts from the sidebar (`providers/<id>.json`)

A provider that can discover and add hosts offers it while it runs, so the sidebar can do it without knowing what a host is to that provider or assuming SSH. It atomically writes `$XDG_RUNTIME_DIR/omarchy-spaces/providers/<id>.json` (mode `0600`) with `space_session::write_provider_report`:

```json
{
  "version": 1,
  "id": "rex",
  "label": "Rex",
  "hosts": {
    "add": ["/usr/bin/space-rex", "host", "add", "--check"],
    "discover": ["/usr/bin/space-rex", "host", "discover"]
  },
  "pid": 12345,
  "started": "987654"
}
```

While any running provider offers `hosts.add`, the expanded sidebar shows a globe at the right of its search row, which opens an **Add a host** dialog (with a provider selector when more than one provider offers it). If the provider sets `hosts.discover`, the dialog runs it and expects a JSON array of `{ "name", "target", "detail" }` entries, `name` being the name adding it will give it (providers that connect over SSH can use `space_session::ssh_hosts::discover_ssh_hosts()`). Adding a discovered or typed host runs `hosts.add` with only its target appended, such as `/usr/bin/space-rex host add --check vps`: the provider picks the name, and Spaces doesn't parse the target. The dialog's own text comes from Spaces, naming the provider by its `label`, so a provider explains what a host is to it in its own docs. Names are the provider's own, without its id: the host's sidebar group is `<provider>.<name>`, such as `rex.vps`.

The `hosts.add` command runs without a terminal, so it must not prompt. It exits `0` once the host is added, printing the name it's under as the last line of stdout, and the dialog shows it as added until that name's group goes; a discovered host shows as added too whenever the provider has a sidebar group of its `name`. Otherwise it prints why on the last line of stderr (an error prefixed `<program>: ` loses the prefix) and exits non-zero, and the dialog shows that line under the host. Say what to do in a terminal instead, with the command in backticks: the dialog offers a Copy button for the first one, as in ``Couldn't add vps here: ssh needs you to answer something (a password or a new host key). Run `ssh vps` in a terminal, then add it again.``

The dialog is a floating window rather than a layer over the windows, so whatever the provider brings up meanwhile, such as a password manager asking to approve a key, opens on top of it. With `pid` and `started` set, `space watch` stops offering what a provider offered once it exits, and prunes its file.

## Rust helper crate (`sessions/sdk`)

Rust providers can depend on `space-session` (`sessions/sdk/`) for window reports, OSC 7577, typed `space` JSON and events, and the checks for closing a session when its window closes. It prescribes no daemon protocol.
