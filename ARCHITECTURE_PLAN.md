# Architecture plan: windows, reports and standard terminal protocols

Spaces should be able to take on what session servers like Rex ship next (new kinds of blocks such as a browser, program resume, syncing across devices) without learning anything about them. This plan slims the session primitives down to a few general ideas built on standard terminal protocols, before they're released.

## Principles

- **Spaces groups windows, not sessions** (see AGENTS.md). Companions such as `space-rex` map their own model onto windows. Nothing Rex-specific goes into core.
- **Standard protocols over Spaces-specific ones.** Programs already speak OSC 7501 (status), OSC 7577 (program resume) and OSC 7 (working directory). Spaces should understand those, rather than ask every program to learn a Spaces API.
- **One way to say what a window is and how to bring it back,** whatever kind of window it is.
- **Reshape now.** `--exec`, `--beside`, `attached/<pid>.json`, its `restore` field and the `restore.*` events all came after 0.3.1, and `space shell` is a hidden command. None of these are released contracts yet.

## Where we are

`space shell` (`src/shell.rs`, `src/pty.rs`) does six jobs:

1. A transparent PTY proxy that reads OSC 7501 and OSC 133, so agent status works in any terminal emulator.
2. `SPACES_RUN`: a JSON command in an environment variable, run before the user's shell starts.
3. `--exec`: runs that command as the terminal's only program, closing the window when it ends.
4. `SPACES_RESUME`: reopens an agent conversation, found by per-agent detection code (`src/agent/`).
5. `SPACES_RESTORE` and its marker files, so `space restore` stops waiting when a restored command exits early.
6. The `shell = [...]` config hook. Companions read `SPACES_RUN` themselves (`sessions/rex/src/commands.rs`), so an internal detail has leaked into the companion contract.

Besides these, terminals can report themselves through `attached/<pid>.json` (`sessions/sdk/src/protocol.rs`), whose `restore` command `space restore` replays inside a terminal. Spaces finds that file only by walking a terminal's processes (`src/terminal.rs`). `space ls --json` and `space events` describe only `terminals` (every other window is a count), and saved sessions know only terminals and browsers (`WindowKind` in `src/session.rs`).

So jobs 2, 3, 4 and 6, plus `attached.restore`, are five ways of saying "what this window runs, and how to bring it back". And every primitive assumes the window is a terminal.

## Target model

### Core: three ideas

| Idea | What it is |
|---|---|
| Where a window is | What exists now: spaces, tabs, window addresses, `space ls --json`, `space window ls --json`, `space events`. |
| What a window is | One report per window process, the file `attached/<pid>.json`: `session`, `folder`, `checkout`, `program`, `child_pid`, `foreground_pid` and `restore`. |
| How to bring it back | On `space restore`, open the window's `restore` command at its saved place: inside a terminal if it was a terminal, on its own otherwise. Without one, a terminal opens the user's shell in its folder, as now. |

### The terminal adapter

`space shell` stays hidden and does one job: run a command in a PTY, and turn standard terminal protocols into the report for its window.

```
space shell [--in-shell] [-- argv...]
```

- With no `argv`, it runs the user's shell: the config `shell` command, else `$SHELL`.
- With `argv`, it runs `argv` as the terminal's first process, so the window closes when it ends (today's `--exec`).
- With `--in-shell`, it runs `argv` as the foreground job of the user's interactive shell and leaves the shell behind when it ends (today's `space new -- cmd`).
- It sets `OSC7577_TOKEN` for its child and writes its own report, `attached/<its pid>.json`. It reads:
  - OSC 7501 into status (as now);
  - OSC 7577 into the `restore` field of its report;
  - OSC 7 into its report's folder, but only when the OSC 7 host is this machine. A remote folder never becomes the space's folder, which is where new local terminals open. OSC 7 is also unauthenticated, so it's never used to decide where a resumed program starts.

How the launcher passes the command to the adapter can stay internal. An environment variable is fine where quoting through `hyprctl dispatch exec` and the terminal's `-e` would be fragile. The contract others see is plain arguments.

### Companions

- **A companion can declare `restore` either way.** OSC 7577 also works in other terminals that support it. The report file asks for no signing at all.
- **Status and folder go through the PTY.** That's OSC 7501, and OSC 7 for local folders.
- **Everything else goes in the report file.** That's data no standard covers: `session`, `checkout` and the pid hints.
- **No new OSC sequences.** Spaces doesn't invent Spaces-specific escape sequences.
- **The config hook gets its command as arguments.** Spaces runs the hook only where it would have run the user's shell: with no `argv`, or with `--in-shell`.
  - With `shell = ["space-rex", "shell"]` and a command to run, Spaces runs `space-rex shell -- <argv...>`.
  - That means "run this, then give the user a shell", in the companion's own terminal (a Rex block, a Herdr pane).
  - The hook never reads Spaces' environment variables.
  - Commands that end the window (`space shell -- argv` without `--in-shell`, including restores) never go through the hook.
- **Companions don't pass the token on.** A companion that starts programs in another terminal (a Rex block or a Herdr pane) doesn't pass `OSC7577_TOKEN` into it, as the spec requires of nested terminals. That terminal resumes its own programs. The companion's attach process reports its own restore command to the adapter.
- **Companions keep their links in `space meta`.** They store how a space maps to their own model there (`rex.session`, `herdr.space`), not in a private state file, so the link survives restarts and scripts can see it.

### How reports combine

One rule for every window, terminal or not. A window's reports are the ones written by processes in its process tree: the window's own process, the adapter, and anything inside the adapter.

- **`restore`** comes from the outermost report that has one. So the adapter's accepted OSC 7577 record wins over an inner companion's file, and an inner companion's `restore` still counts when the adapter has no record.
- **Every other field** comes from the innermost report that sets it, else from probing `/proc`, as now.

## Steps

### 1. The hook gets its command as arguments

- Give `space shell` the `[--in-shell] [-- argv...]` interface above. Keep the launcher's internal transport if quoting demands it.
- Run the config hook as `<hook...> -- <argv...>` when there's a command.
- Remove `parse_spaces_run` from space-rex. `space-rex shell -- <argv...>` runs the command inside its Rex block.
- Move the "run this, then the user's shell" argv builder into `sessions/sdk`. It's `build_interactive_argv` in osc-7501, and today space-rex has its own copy in `exec_local_shell`. Every companion's hook needs it for its own terminals, and Spaces' `--in-shell` should behave the same way.
- Decide whether to rename `attached/` (see open questions), since this is the last chance before it ships.
- **Done when:**
  - `space new -- cmd` and `space new --exec -- cmd` behave as today, and are tested;
  - space-rex doesn't read `SPACES_RUN`;
  - the hook docs (`docs/guide/configuration.md`, `docs/internals/session-providers.md`, `sessions/rex/README.md`) describe the argument contract.

### 2. OSC 7577 in the adapter

Implement the terminal side of the [Program Resume Protocol](https://www.superlogical.com/rex/docs/build/program-resume). The report format doesn't change, so this step doesn't hold up a release.

- **Token:** generate a random token per terminal (at least 22 characters of `[A-Za-z0-9_-]`, from a secure random source) and set it only in the child's environment.
- **Parsing:** extend the scanner in `src/pty.rs` to OSC 7577. Check the `mac` and the `time` before anything else, then parse strictly.
  - The `mac` is plain SHA-256 over the body, a `:` and the token, not HMAC.
  - The `time` must be within 60 seconds, and no older than the last accepted report for that pid.
- **Validating the pid:** same user, a descendant of the adapter's child, and a matching start time.
- **Records:**
  - Write each accepted record into the `restore` field of the adapter's report as soon as it's accepted.
  - `clear` removes a record.
  - A record goes about 2 seconds after its owner exits, unless the terminal itself is ending.
  - When records conflict, prefer an ancestor's record over a descendant's.
- **Keeping and discarding:** this already follows from how Spaces saves sessions. A window the user closes leaves the saved session, while windows open at logout stay in it.
- **Restoring:** run the record's command with `space shell -- argv`, or with `--in-shell` when its owner wasn't the first process. Use the record's `cwd` when it has one, and don't resume if that directory is gone. Don't retry a resume that failed.
- **space-rex:** `attach` reports itself with OSC 7577.
  - It leaves out `cwd`: its own folder is `$HOME`, and a remote folder would make `space restore` drop the window.
  - It can keep writing `restore` into its report file too, for terminals without OSC 7577.
- **Done when:**
  - the spec's example reports, with the `dummy-token-replace-me` token, are unit tests that pass;
  - the spec's `resume-wrap ssh <host>` example comes back after `space restore`;
  - space-rex panes come back through OSC 7577;
  - output that doesn't know the token (`cat` of a file holding a report) creates no record.

This step adds code (token, parser, pid checks, exit grace) before step 3 lets any be removed. It's worth it because the protocol is standard.

### 3. Agent conversation detection becomes a fallback

- Use OSC 7577 records first. Keep the per-agent conversation code (`src/agent/`) only as a fallback for terminals that have no record, like Rex's detection rules.
- Agent status is separate and unchanged: Spaces keeps reading Claude's status from its notes, and OSC 7501 from everyone.
- Check whether programs that already report (Pi, and Claude through the hook `rex skill setup` installs) resume in plain Spaces terminals.
- Once the fallback no longer needs `SPACES_RESUME` as a public variable, make it internal or drop it. As agents report for themselves, the fallback code for each can go.
- **Done when:** an agent that reports OSC 7577 resumes without any code for it in Spaces, and the existing agents still resume.

### 4. Windows that aren't terminals

**4a, a `windows` list.** It's cheap, and useful to scripts anyway:
- Add a `windows` list per space to `space ls --json` and `space events`, each with `address`, `tab`, `class`, `title` and `session`. Keep `terminals` alongside.
- Look reports up by the window's own process ID (`pid` in `hyprctl clients`) as well as inside terminals.
- Add `windows` to the `changed` list of `space.changed`.

**4b, opening and restoring any window.** Do this when the first non-terminal block type ships, so it follows the real shape of the API:
- Add `space open [-s <space> | --beside <window>] [--silent] [--json] -- <cmd>`, which opens any command on a tab and prints its window address.
- Restore a non-terminal window from its report's `restore` command, on its saved tab.
- Later, consider having Spaces' own browser restore use the same path.

### 5. Companion follow-ups: space-rex now, space-herdr next

These aren't core changes. They're written for space-rex. The same logic applies to a future space-herdr, so when space-herdr starts, move the shared parts into `sessions/sdk`:
- the on-screen test from live report files;
- ignoring new blocks briefly;
- adopting only into linked spaces;
- closing after a debounce, if Hyprland is still running and the machine isn't shutting down;
- grouping windows into tabs by membership.

Extract them while writing the second companion, not before.

**Whether a block is on screen.** The daemon decides this from live report files: a block is on screen while some `attached/*.json` with a valid pid and start time has it as its `session`. It uses that test both before closing a block and before adopting one.
- **Fixes a real bug:** `space ls` and `space events` skip windows on special workspaces (`src/live.rs:412`). So moving a Rex window to the scratchpad closes its block after the 150 ms debounce. When the window comes back, `attach` finds its block gone and exits.
- **Ignore new blocks briefly.** `space-rex shell` writes its report claiming a block as soon as Rex returns it, before anything else. The daemon ignores blocks it first saw less than about 300 ms ago, which covers Rex announcing a block slightly before the shell's report lands, so blocks opened on other devices still appear almost at once.
- **Delete `pending.rs`,** which these two replace.

**Adoption scope.** By default, adopt only into sessions linked with `rex.session`. Make "new sessions from other devices become spaces" opt-in.

**Opening a terminal faster:**
- Pass the `session_id` that `shell` already knows into `attach`, so it doesn't scan every session to find it again.
- Time `Super+Enter` until the prompt appears, with and without the hook.
- Don't route opening through the daemon over a socket. That would make every new terminal depend on the daemon running.

**Splits.** Map a split in Spaces to a split in the same Rex window (`session.new_split`), so other Rex clients see the same tabs and splits. Use `SPACE_ID` plus one `space current --json` call to find the window's tab, rather than adding more round trips.

**Other kinds of block.** Choose a viewer by block flavor. Today only shell blocks are adopted, which is the right default until another kind ships.

**Sharing and building:**
- Move the typed `space ls --json` and `space events` structs from space-rex's `src/spaces.rs` into `sessions/sdk`, since every companion needs them.
- Consider taking space-rex out of the workspace's `default-members`, so building and testing Spaces doesn't build it. CI then tests it explicitly.

## Contracts once this is done

- **`space shell [--in-shell] [-- argv...]`:** hidden, and only used by Spaces' launcher, its restore, and the config hook's caller.
- **`shell = [...]` in `config.toml`:** run in place of `$SHELL`. With a command (`--in-shell`), it gets the command after `--`, to run and then give the user a shell.
- **`attached/<pid>.json`:** what a window is, and its `restore` command, for any window. Reports combine as described above.
- **Terminal protocols:** OSC 7501 for status and OSC 7577 for resume are supported. OSC 7 is used only when its host is this machine.
- **`space ls --json` and `space events`:** `windows` alongside `terminals`, plus the restore events.
- **`space open`:** added in step 4b.

## Not in this plan

- No Rex-specific code, block types, or Rex client in core.
- No new escape sequences, and no Spaces RPC protocol.
- No settings UI or trust-rule language unless the open questions below call for one.

## Open questions

- **Trust for OSC 7577.** Accept every report that passes the token checks (about as strict as today, where any same-user process can write a report file), or add an allowlist in `config.toml` like Rex's trust rules? Never resume when running as root.
- **Should `attached/` be renamed** to something like `windows/` now that it describes any window? It's unreleased, so it's now or never.
- **Does Rex's Claude hook report in any terminal** that sets `OSC7577_TOKEN`, or only inside Rex?
- **Do herdr-core terminal addresses survive a herdr-core restart or a reboot?** osc-7501 used the address as the token, and handled `restarted` events. If addresses change, space-herdr's `restore` command needs a stable id to attach by, such as a label it sets on the terminal. The plan allows that, because the `restore` command means nothing to Spaces.
- **Release order.** Step 1, and the rename decision, should land before the next release, because they change contracts. Steps 2 and later don't change the report format, so they can follow.
