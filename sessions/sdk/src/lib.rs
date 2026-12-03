//! Shared window-report, OSC 7577, Spaces JSON, and TTY/runtime helpers for
//! Omarchy Spaces and its companions (`space-rex`, `space-herdr`, `space-tmux`,
//! and SSH wrappers).

pub use osc7577;
pub mod protocol;
pub mod runtime;
pub mod spaces;
pub mod tty;

pub use protocol::{
    COMPANION_REPORT_VERSION, CompanionReport, GROUP_REPORT_VERSION, GroupAction, GroupReport,
    Handle, Restore, WINDOW_REPORT_VERSION, WindowReport, deserialize_restore,
};
pub use runtime::{
    ReportGuard, build_interactive_argv, build_resume_interactive_argv, companions_dir, groups_dir,
    hyprland_alive, is_known_shell_path, list_live_companions, list_live_groups, list_live_reports,
    parse_etc_shells, process_started, read_window_report, remove_companion_report,
    remove_group_report, should_close_on_hangup, shutting_down, user_shell, valid_group_id,
    windows_dir, write_companion_report, write_group_report, write_window_report,
};
pub use spaces::{
    CreatedSpace, CreatedTab, CreatedTerminal, CurrentPlace, SpaceEvent, SpaceInfo, SpaceList,
    TabInfo, TerminalInfo, WindowInfo,
};
pub use tty::{ExitReason, HupPipe, RawGuard, WinchPipe, get_winsize, write_all_fd};
