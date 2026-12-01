//! TTY, signal self-pipe, and fd I/O helpers shared by `space shell` and
//! interactive companion attach clients. The helpers come from [`rawtty`].

pub use rawtty::{HupPipe, RawGuard, WinchPipe, get_winsize, write_all_fd};

/// Why an interactive attach loop ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    /// Explicit detach (`Ctrl+\`) or remote session destroyed/connection lost.
    Detach,
    /// Outer terminal window closed (`SIGHUP`/`SIGTERM`/TTY EOF).
    Hangup,
    /// Inner shell/program exited or the terminal stream closed.
    ProcessEnded,
}
