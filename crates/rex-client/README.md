# `rex-client`

Minimal, zero-async Rust client for a [Rex](https://www.superlogical.com/rex) server's control (`rex.control.v1`) and terminal data (`rex.data.terminal.v1`) WebSocket protocols over Unix sockets, TCP, and SSH (`ssh://` via `rex __internal dial-stdio`).

Includes:

- Cross-platform endpoint parsing and local discovery across Linux and macOS (`Endpoint`, `discover_socket`, `parse_socket_address`).
- Self-contained RFC 6455 WebSocket framing over Unix sockets, TCP, and SSH stdio (`WebSocket`) with no async runtime dependencies.
- Structured errors and typed control models (`ApiError`, `Welcome`, `RexSession`, `ViewBlock`, `LiveBlock`, `RexEvent`, `BlockProcess`, `ProgramStatusRecord`).
- High-level control helpers (`RexControl`, `create_session`, `new_window`, `new_split`, `transfer_block`, `set_session_label`, `set_window_label`, `close_block`, `list_sessions_with_blocks`, `connect_for_attach`, `watch_sessions`, and rev-23 `UndoCloser`).
- Terminal data stream `HELLO`/`RESUME`/`WELCOME`/`REJECT` framing and stream helpers (`open_terminal_stream`, `resume_terminal_stream`, `TerminalDataStream`).
