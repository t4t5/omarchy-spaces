//! Runtime window report types written by live window processes into
//! `$XDG_RUNTIME_DIR/omarchy-spaces/windows/<pid>.json` and exposed in
//! `space ls --json`, `space window ls --json`, and `space events`.

use serde::{Deserialize, Serialize};

/// Version of the ephemeral `windows/<pid>.json` runtime report file.
pub const WINDOW_REPORT_VERSION: u32 = 1;

fn default_window_report_version() -> u32 {
    WINDOW_REPORT_VERSION
}

/// Identifies one live session item inside a companion tool.
///
/// `token` is completely opaque to Spaces: a companion might store a tmux pane
/// ID, a remote daemon handle, or a host-qualified identifier. Spaces exposes
/// `(provider, token)` as `session` in its JSON outputs without interpreting it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Handle {
    pub provider: String,
    pub token: String,
}

/// Ephemeral runtime report written atomically by any live window process (or
/// `space shell` adapter) at `$XDG_RUNTIME_DIR/omarchy-spaces/windows/<pid>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowReport {
    #[serde(default = "default_window_report_version")]
    pub version: u32,
    pub pid: u32,
    /// Start time of `pid` from field 22 of `/proc/<pid>/stat`, preventing
    /// recycled PIDs from reading stale reports.
    pub started: String,
    /// Opaque session handle for the window's item, if backed by a companion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Handle>,
    /// Inner shell PID inside a local multiplexer (for `context::from_ancestors`
    /// and PID-targeted `space status` reports).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_pid: Option<u32>,
    /// Foreground process PID inside a local multiplexer (for built-in agent
    /// status fallback).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_pid: Option<u32>,
    /// Current working directory of the process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Git checkout / repository root containing `folder`, if known (lets
    /// remote companions keep the repo name on `cd src` without local `.git`
    /// probes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<String>,
    /// Foreground command name (`claude`, `nvim`), or `None` at the prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    /// Command argv Spaces should run to bring this window back on
    /// `space restore` (non-empty, no shell parsing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<Vec<String>>,
    /// Whether `restore` should run inside the user's interactive shell
    /// (`space shell --in-shell`) rather than as the terminal's sole process.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restore_in_shell: bool,
    /// Explicit working directory required to run `restore` (e.g. from OSC 7577
    /// `cwd`). When set and the directory no longer exists on restore, the
    /// command is not resumed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_cwd: Option<String>,
}

impl WindowReport {
    /// Creates an empty report for `(pid, started)`.
    pub fn new(pid: u32, started: impl Into<String>) -> Self {
        Self {
            version: WINDOW_REPORT_VERSION,
            pid,
            started: started.into(),
            session: None,
            child_pid: None,
            foreground_pid: None,
            folder: None,
            checkout: None,
            program: None,
            restore: None,
            restore_in_shell: false,
            restore_cwd: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_window_report() {
        let report = WindowReport {
            version: WINDOW_REPORT_VERSION,
            pid: 42,
            started: "987654".into(),
            session: Some(Handle {
                provider: "rex".into(),
                token: "hal-1:pane-3".into(),
            }),
            child_pid: Some(100),
            foreground_pid: Some(101),
            folder: Some("/srv/app/src".into()),
            checkout: Some("/srv/app".into()),
            program: Some("claude".into()),
            restore: Some(vec![
                "space-rex".into(),
                "attach".into(),
                "hal-1:pane-3".into(),
            ]),
            restore_in_shell: false,
            restore_cwd: None,
        };
        let json = serde_json::to_string(&report).unwrap();
        let parsed: WindowReport = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, report);

        let mut in_shell = report;
        in_shell.restore_in_shell = true;
        in_shell.restore_cwd = Some("/home/user/project".into());
        let json = serde_json::to_string(&in_shell).unwrap();
        let parsed: WindowReport = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, in_shell);
    }

    #[test]
    fn defaults_version_and_omits_optional_fields() {
        let raw = r#"{"pid":7,"started":"123"}"#;
        let parsed: WindowReport = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.version, WINDOW_REPORT_VERSION);
        assert_eq!(parsed.session, None);
        assert_eq!(parsed.restore, None);
        assert!(!parsed.restore_in_shell);
        assert_eq!(parsed.restore_cwd, None);

        let value = serde_json::to_value(&parsed).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "version": 1,
                "pid": 7,
                "started": "123",
            })
        );
    }
}
