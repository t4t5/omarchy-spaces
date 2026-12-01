//! Minimal, zero-async Rust client for the Rex control (`rex.control.v1`) and
//! terminal data (`rex.data.terminal.v1`) WebSocket protocols over Unix
//! sockets, TCP, and SSH stdio.

mod client;
mod data;
mod endpoint;
mod error;
mod event;
mod types;
mod view;
mod ws;

pub use client::{
    AttachLookup, CONTROL_TIMEOUT, REX_API_REVISION, RexControl, connect_for_attach,
    create_session, list_sessions_with_blocks, new_split, new_window, set_session_label,
    set_window_label,
};
pub use data::{
    DataRejectReason, DataWelcome, TerminalDataStream, decode_server_handshake, encode_hello,
    encode_resume, open_terminal_stream, resume_terminal_stream,
};
pub use endpoint::{Endpoint, discover_socket, parse_socket_address};
pub use error::{Error, InvalidEndpoint, Result};
pub use event::{BlockEvent, Event, SessionEvent};
pub use types::{
    ApiError, BlockProcess, NewSession, ProcessInfo, ProgramStatusRecord, RexSession,
    ShellBlockOptions, ViewBlock, Welcome,
};
pub use view::{
    Block, Layer, LayerKind, LayerState, LayoutNode, SHELL_FLAVOR, SessionView, Split,
    SplitDirection, Window, is_default_window_label,
};
pub use ws::{Message, WebSocket};
