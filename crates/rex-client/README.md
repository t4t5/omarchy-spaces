# `rex-client`

Minimal, zero-async Rust client for a [Rex](https://www.superlogical.com/rex) server's control (`rex.control.v1`) and terminal data (`rex.data.terminal.v1`) WebSocket protocols over Unix domain sockets.

Includes:

- Self-contained RFC 6455 Unix WebSocket framing (`ws::UnixWebSocket`) with no async runtime or TLS dependencies.
- Local Rex socket discovery (`discover_socket`, `parse_socket_address`).
- Control connection (`RexControl`), session/window/block helpers (`create_session`, `new_window`, `new_split`, `transfer_block`, `set_session_label`, `set_window_label`, `close_block`, `list_sessions_with_blocks`, `connect_for_attach`, `watch_sessions`), and rev-23 `UndoCloser`.
- Terminal data stream handshake (`open_terminal_stream`, `TerminalDataStream`).
