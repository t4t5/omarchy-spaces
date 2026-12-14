#![doc = include_str!("../README.md")]

mod client;
mod data;
mod endpoint;
mod error;
mod event;
mod ssh;
mod types;
mod view;
mod ws;

pub use client::{
    CONTROL_TIMEOUT, REX_API_REVISION, RexControl, create_session, list_sessions_with_blocks,
    new_split, new_window, set_session_label, set_window_label,
};
pub use data::{
    DataRejectReason, DataWelcome, TerminalDataStream, decode_server_handshake, encode_hello,
    encode_resume, open_terminal_stream, resume_terminal_stream,
};
pub use endpoint::{Endpoint, discover_socket, parse_socket_address};
pub use error::{Error, InvalidEndpoint, Result};
pub use event::{BlockEvent, Event, PerformRequest, SessionEvent};
pub use ssh::{ssh_command, ssh_login, ssh_refusal};
pub use types::{
    ApiError, BlockProcess, NewSession, ProcessInfo, ProgramStatusRecord, RexSession,
    ShellBlockOptions, ViewBlock, Welcome,
};
pub use view::{
    Block, Layer, LayerKind, LayerState, LayoutNode, SHELL_FLAVOR, SessionView, Split,
    SplitDirection, Window, is_default_window_label,
};
pub use ws::{Message, WebSocket};
