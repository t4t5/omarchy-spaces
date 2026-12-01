//! Shared window-report, OSC 7577, Spaces JSON, and TTY/runtime helpers for
//! Omarchy Spaces and its companions (`space-rex`, `space-herdr`, `space-tmux`,
//! and SSH wrappers).

pub use osc7501;
pub use osc7577;
pub mod protocol;
pub mod runtime;
pub mod spaces;
pub mod tty;

pub use protocol::{Handle, Restore, WINDOW_REPORT_VERSION, WindowReport, deserialize_restore};
pub use runtime::{
    ReportGuard, build_interactive_argv, build_resume_interactive_argv, hyprland_alive,
    is_known_shell_path, list_live_reports, parse_etc_shells, process_started, read_window_report,
    should_close_on_hangup, shutting_down, user_shell, windows_dir, write_window_report,
};
pub use spaces::{
    CreatedSpace, CreatedTab, CreatedTerminal, CurrentPlace, SpaceEvent, SpaceInfo, SpaceList,
    TabInfo, TerminalInfo, WindowInfo,
};
pub use tty::{ExitReason, HupPipe, RawGuard, WinchPipe, get_winsize, write_all_fd};
