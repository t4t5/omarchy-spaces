//! Runtime state types written by terminal processes into
//! `$XDG_RUNTIME_DIR/omarchy-spaces/attached/<pid>.json` and exposed in
//! `space ls --json`, `space window ls --json`, and `space events`.

use serde::{Deserialize, Serialize};

/// Version of the ephemeral `attached/<pid>.json` runtime state file.
pub const ATTACHED_STATE_VERSION: u32 = 1;

fn default_attached_state_version() -> u32 {
    ATTACHED_STATE_VERSION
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

/// Ephemeral runtime state written atomically by any live terminal client at
/// `$XDG_RUNTIME_DIR/omarchy-spaces/attached/<pid>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachedState {
    #[serde(default = "default_attached_state_version")]
    pub version: u32,
    pub pid: u32,
    /// Start time of `pid` from field 22 of `/proc/<pid>/stat`, preventing
    /// recycled PIDs from reading stale state.
    pub started: String,
    /// Opaque session handle for the attached item, if backed by a companion.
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
    /// Command argv Spaces should run under `space shell --exec` to bring this
    /// window back on `space restore` (non-empty, no shell parsing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<Vec<String>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_attached_state() {
        let state = AttachedState {
            version: ATTACHED_STATE_VERSION,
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
        };
        let json = serde_json::to_string(&state).unwrap();
        let parsed: AttachedState = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, state);
    }

    #[test]
    fn defaults_version_and_omits_optional_fields() {
        let raw = r#"{"pid":7,"started":"123"}"#;
        let parsed: AttachedState = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.version, ATTACHED_STATE_VERSION);
        assert_eq!(parsed.session, None);
        assert_eq!(parsed.restore, None);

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
