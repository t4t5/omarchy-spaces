# `rex-attach`

Lightweight, pure-Rust VT pass-through bridge for attaching any Unix terminal emulator (Ghostty, Kitty, Foot, Alacritty, tmux, SSH) to a [Rex](https://www.superlogical.com/rex) shell block.

Unlike full TUI clients that embed a second terminal emulator, `rex-attach` passes live VT bytes straight through to your outer terminal while handling the tricky bridge details:

- Skips Rex's initial binary `GHOSTSNP` snapshot (`SnapshotSkipper`) and replays screen state via `format: "vt"`.
- Strips Rex's nonce-authenticated `ESC _ rex1;<nonce>;... ST` in-band metadata (`ApcStripper`).
- Drops terminal queries that Rex already answered (`QueryFilter`) so your outer terminal doesn't inject late replies as stray keystrokes.
- Re-emits Rex server-side `program_status` records as OSC 7501 sequences.
- Reports its own resume command via OSC 7577 when running inside an OSC 7577-capable terminal.
- Reconnects with backoff when the server drops, and follows `session.transfer_window` moves in-place.

## Install

```sh
cargo install --path crates/rex-attach
```

## Usage

```sh
rex-attach [block:...|session:...|label]
rex-attach -S /path/to/server.sock block:...
rex-attach -S ssh://user@host block:...
```

Press `Ctrl+\` to detach while leaving the Rex block running.

`--close-on-hangup` closes the Rex block when the outer terminal hangs up. A hangup also happens when you log out, your window manager restarts, or the machine shuts down, so this flag closes the block then too. Use it only for blocks that are cheap to lose. A tool embedding `rex-attach` can implement `AttachHooks::should_close_on_hangup` to tell a closed window from a session ending.

As a library (`default-features = false`), downstream tools can implement `AttachHooks` to observe live block state (`child_pid`, `foreground_pid`, `folder`, `program`, `session_id`) or customize resume and hangup behavior. The `lookup` module holds the session handling attach is built on: `connect_for_attach` resolves a target while telling a gone block from an unreachable server, `find_block_session` finds the session holding a block after its window moves, and `destroy_if_empty` destroys a session once its last block closes, since Rex keeps empty sessions open.
