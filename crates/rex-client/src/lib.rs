//! Minimal, zero-async Rust client for the Rex control (`rex.control.v1`) and
//! terminal data (`rex.data.terminal.v1`) WebSocket protocols over Unix
//! sockets, TCP, and SSH stdio.

pub mod client;
pub mod data;
pub mod endpoint;
pub mod error;
pub mod types;
pub mod ws;

pub use client::{
    AttachLookup, CONTROL_TIMEOUT, REX_API_REVISION, RexControl, SHELL_FLAVOR, UndoCloser,
    close_block, connect_for_attach, create_session, destroy_if_empty, find_block_session,
    is_default_window_label, list_sessions_with_blocks, new_split, new_window, parse_file_uri,
    parse_session_list, session_is_listed, set_session_label, set_window_label, transfer_block,
    view_blocks, view_contains_block, view_has_other_block, watch_sessions,
};
pub use data::{
    DataRejectReason, DataWelcome, TerminalDataStream, decode_server_handshake, encode_hello,
    encode_resume, open_terminal_stream, resume_terminal_stream,
};
pub use endpoint::{Endpoint, discover_socket, parse_socket_address};
pub use error::{Error, InvalidEndpoint, Result};
pub use types::{
    ApiError, BlockProcess, LiveBlock, ProcessInfo, ProgramStatusRecord, RexEvent, RexSession,
    ShellBlockOptions, ViewBlock, Welcome,
};
pub use ws::{OP_BINARY, OP_CLOSE, OP_TEXT, WebSocket};
