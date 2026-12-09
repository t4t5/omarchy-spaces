//! Shared window-report, OSC 7577, Spaces JSON, and TTY/runtime helpers for
//! Omarchy Spaces and its session providers (`space-rex`, `space-herdr`,
//! `space-tmux`, and SSH wrappers).

pub use osc7577;
pub mod protocol;
pub mod runtime;
pub mod spaces;
pub mod ssh_hosts;
pub mod tty;

pub use protocol::{
    DiscoveredHost, GROUP_REPORT_VERSION, GroupAction, GroupReport, Handle,
    PROVIDER_REPORT_VERSION, ProviderHosts, ProviderReport, Restore, WINDOW_REPORT_VERSION,
    WindowReport, deserialize_restore,
};
pub use runtime::{
    ReportGuard, build_interactive_argv, build_remote_interactive_argv,
    build_resume_interactive_argv, current_exe_string, exec_here, exec_local_shell, group_id,
    groups_dir, hyprland_alive, is_known_shell_path, list_live_groups, list_live_providers,
    list_live_reports, parse_etc_shells, process_started, providers_dir, read_window_report,
    remove_group_report, remove_provider_report, should_close_on_hangup, shutting_down, user_shell,
    valid_group_id, valid_group_name, valid_provider_id, windows_dir, write_group_report,
    write_provider_report, write_window_report,
};
pub use spaces::{
    CreatedSpace, CreatedTab, CreatedTerminal, CurrentPlace, EXEC_META_KEY, GROUP_META_KEY,
    LABEL_ECHO_TTL, LabelEchoes, PendingRename, RENAME_TTL, SpaceEvent, SpaceInfo, SpaceList,
    TabInfo, TerminalInfo, WindowInfo,
};
pub use tty::{ExitReason, HupPipe, RawGuard, WinchPipe, get_winsize, write_all_fd};
