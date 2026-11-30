//! Shared attached-state types and TTY/runtime helpers for Omarchy Spaces
//! companions (`space-rex`, `space-herdr`, `space-tmux`, and SSH wrappers).

pub mod protocol;
pub mod runtime;
pub mod tty;

pub use protocol::{ATTACHED_STATE_VERSION, AttachedState, Handle};
pub use runtime::{
    StateGuard, attached_dir, is_known_shell_path, lock_file, on_path, parse_etc_shells,
    process_started, read_attached_state, should_close_on_hangup, shutting_down,
    write_attached_state,
};
pub use tty::{ExitReason, HupPipe, RawGuard, WinchPipe, get_winsize, write_all_fd};
