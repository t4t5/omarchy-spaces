# `rex-attach`

Lightweight, pure-Rust VT pass-through bridge for attaching any Unix terminal emulator (Ghostty, Kitty, Foot, Alacritty, tmux, SSH) to a [Rex](https://www.superlogical.com/rex) shell block.

Unlike full TUI clients that embed a second terminal emulator, `rex-attach` passes live VT bytes straight through to your outer terminal while handling the tricky bridge details:

- Skips Rex's initial binary `GHOSTSNP` snapshot (`SnapshotSkipper`) and replays screen state via `format: "vt"`.
- Strips Rex's nonce-authenticated `ESC _ rex1;<nonce>;... ST` in-band metadata (`ApcStripper`).
- Drops terminal queries that Rex already answered (`QueryFilter`) so your outer terminal doesn't inject late replies as stray keystrokes.
- Re-emits Rex server-side `program_status` records as OSC 7501 sequences.
- Reports its own resume command via OSC 7577 when running inside an OSC 7577-capable terminal.
- Claims the block it shows (`session.own_block`), so `rex open` run in it opens its URL on this machine: with `xdg-open` (`open` on macOS), or through `AttachHooks::open_url`. A remote server can open only `http`, `https` and `mailto` links.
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

When the attached block was the last one in its session and it closes, `rex-attach` destroys the session too, so empty sessions don't pile up. A tool that keeps the session for later can set `AttachOptions::keep_empty_session`.

As a library (`default-features = false`), implement `AttachHooks` to follow the block's state or change how resume and hangups work.
