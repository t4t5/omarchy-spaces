//! Shared protocol types, CLI runner, and TTY/runtime helpers for
//! `space-session-*` session providers.

pub mod protocol;
pub mod provider;
pub mod runtime;
pub mod tty;

pub use protocol::{
    ATTACHED_STATE_VERSION, AliveRequest, AttachedState, CloseSpaceRequest, CloseTerminalRequest,
    ListedItem, LiveTerminal, OpenRequest, OpenResponse, PROTOCOL_VERSION, PlaceRequest,
    RenameSpaceRequest, RenameTabRequest, RpcRequest, RpcResponse, Terminal, WatchEvent,
};
pub use provider::{Provider, run_cli};
pub use runtime::{
    StateGuard, attached_dir, build_interactive_argv, is_known_shell_path, lock_file,
    normalize_status_word, on_path, parse_etc_shells, process_started, provider_state_dir,
    read_attached_state, should_close_on_hangup, status_rank, write_attached_state,
};
pub use tty::{ExitReason, HupPipe, RawGuard, WinchPipe, get_winsize, write_all_fd};
