# `rex-client`

Minimal, zero-async Rust client for a [Rex](https://www.superlogical.com/rex) server's control (`rex.control.v1`) and terminal data (`rex.data.terminal.v1`) WebSocket protocols over Unix sockets, TCP, and SSH (`ssh://` via `rex __internal dial-stdio`).

Includes:

- Cross-platform endpoint parsing and local discovery across Linux and macOS (`Endpoint`, `discover_socket`, `parse_socket_address`).
- A sync WebSocket client over Unix sockets, TCP, and SSH stdio (`WebSocket`), built on [`tungstenite`](https://crates.io/crates/tungstenite) with no async runtime. It returns its own `Message` enum, so callers never depend on tungstenite's types, and `try_recv` never blocks, so it fits a `poll()` loop.
- Typed errors: `Error` tells a bad address (`InvalidEndpoint`), an unreachable server (`Connect`), a dropped or closed connection (`Io`, `Closed`), a refused request (`Api`, carrying Rex's `ApiError`), a rejected data stream (`DataRejected`) and a malformed reply (`Protocol`) apart, so callers can decide whether to retry.
- Typed control models (`Welcome`, `RexSession`, `ViewBlock`, `LiveBlock`, `RexEvent`, `BlockProcess`, `ProgramStatusRecord`).
- High-level control helpers (`RexControl`, `create_session`, `new_window`, `new_split`, `transfer_block`, `set_session_label`, `set_window_label`, `close_block`, `list_sessions_with_blocks`, `connect_for_attach`, `watch_sessions`, and rev-23 `UndoCloser`).
- Terminal data stream `HELLO`/`RESUME`/`WELCOME`/`REJECT` framing and stream helpers (`open_terminal_stream`, `resume_terminal_stream`, `TerminalDataStream`).
