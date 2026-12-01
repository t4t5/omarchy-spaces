//! Minimal, zero-async Rust client for the Rex control (`rex.control.v1`) and
//! terminal data (`rex.data.terminal.v1`) WebSocket protocols.

pub mod client;
pub mod data;
pub mod ws;

pub use client::{
    AttachLookup, CONTROL_TIMEOUT, LiveBlock, REX_API_REVISION, RexControl, RexEvent, RexSession,
    SHELL_FLAVOR, ShellBlockOptions, UndoCloser, ViewBlock, close_block, connect_for_attach,
    create_session, destroy_if_empty, discover_socket, find_block_session, is_default_window_label,
    list_sessions_with_blocks, new_split, new_window, parse_file_uri, parse_session_list,
    parse_socket_address, session_is_listed, set_session_label, set_window_label, transfer_block,
    view_blocks, view_contains_block, view_has_other_block, watch_sessions,
};
pub use data::{TerminalDataStream, open_terminal_stream};
pub use ws::UnixWebSocket;
