# `rex-client`

Minimal, zero-async Rust client for a [Rex](https://www.superlogical.com/rex) server's control (`rex.control.v1`) and terminal data (`rex.data.terminal.v1`) WebSocket protocols over Unix sockets, TCP, and SSH (`ssh://` via `rex __internal dial-stdio`).

This is an unofficial client, not made or supported by Superlogical, the makers of Rex.

Includes:

- Cross-platform endpoint parsing and local discovery across Linux and macOS (`Endpoint`, `discover_socket`, `parse_socket_address`).
- A sync WebSocket client over Unix sockets, TCP, and SSH stdio (`WebSocket`), built on [`tungstenite`](https://crates.io/crates/tungstenite) with no async runtime. It returns its own `Message` enum, so callers never depend on tungstenite's types, and `try_recv` never blocks, so it fits a `poll()` loop.
- Typed errors: `Error` tells a bad address (`InvalidEndpoint`), an unreachable server (`Connect`), a dropped or closed connection (`Io`, `Closed`), a refused request (`Api`, carrying Rex's `ApiError`), a rejected data stream (`DataRejected`) and a malformed reply (`Protocol`) apart, so callers can decide whether to retry.
- Typed control calls on `RexControl` for sessions (`list_sessions`, `attach_all`, `attach`, `attach_session`, `view_session`, `create_session`, `destroy_session`, `set_session_label`), windows (`new_window`, `new_split`, `set_window_label`, `transfer_window`) and blocks (`close_block`, `undo_close`, `block_process`, `block_pwd`, `block_program_status`, `block_format_vt`, `block_resize`, `block_write`, and `send_block_resize` / `send_block_write`, which don't wait for a reply). `call` and `block_method` stay as raw escape hatches for anything not covered yet.
- Typed models: `SessionView`, following the schema Rex publishes for `session.view` (`rex api describe session.view`): its `Window`s, their `Layer`s and `LayoutNode`/`Split` layout trees, and their `Block`s, with helpers `blocks`, `shell_blocks`, `first_block`, `contains_block` and `window_for_block`. Fields Rex sends as `null` read as empty, and unknown layer kinds, states and split directions read as the fallbacks its schema names. Also `Welcome`, `RexSession`, `ViewBlock`, `NewSession`, `BlockProcess`, `ProgramStatusRecord`.
- Typed events (`Event`, `SessionEvent`, `BlockEvent`) from `next_event`, or from `try_next_event` in a `poll()` loop, since `RexControl` is `AsFd`. Events this crate doesn't read yet arrive as `Other` rather than being dropped.
- One-connection helpers (`create_session`, `new_window`, `new_split`, `set_session_label`, `set_window_label`, `list_sessions_with_blocks`).
- Terminal data stream `HELLO`/`RESUME`/`WELCOME`/`REJECT` framing and stream helpers (`open_terminal_stream`, `resume_terminal_stream`, `TerminalDataStream`).
