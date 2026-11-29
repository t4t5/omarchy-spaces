//! Wire protocol types exchanged between `space` and `space-session-*`
//! providers over JSON stdin/stdout RPC, `watch` event streams, and
//! `$XDG_RUNTIME_DIR/omarchy-spaces/attached/`.
//!
//! Spaces speaks only its own terms (`space_id`, `space_label`, `tab`,
//! `tab_label`, `dir`, `command`) plus one opaque [`Terminal`] token per
//! terminal window. Any provider-specific space, session, or tab identifiers
//! stay private to the provider.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Version of the `space-session-*` JSON RPC protocol.
pub const PROTOCOL_VERSION: u32 = 1;

/// Version of the ephemeral `attached/<pid>.json` runtime state file.
pub const ATTACHED_STATE_VERSION: u32 = 1;

fn default_attached_state_version() -> u32 {
    ATTACHED_STATE_VERSION
}

/// Identifies one live terminal inside a session provider.
///
/// `token` is completely opaque to Spaces: a provider might store a tmux pane
/// ID, a remote daemon handle, or a host-qualified identifier. Spaces persists
/// `(provider, token)` in `session.json` and `attached/<pid>.json` and passes
/// `token` back unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Terminal {
    pub provider: String,
    pub token: String,
}

/// Ephemeral runtime state written by any live `space-session-* attach` client
/// at `$XDG_RUNTIME_DIR/omarchy-spaces/attached/<pid>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachedState {
    #[serde(default = "default_attached_state_version")]
    pub version: u32,
    pub pid: u32,
    pub started: String,
    /// Opaque provider handle for the attached terminal.
    pub terminal: Terminal,
    /// Inner shell PID inside the provider (for `context::from_ancestors` and
    /// PID-targeted `space status` reports).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_pid: Option<u32>,
    /// Foreground process PID inside the provider (for built-in agent fallback).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_pid: Option<u32>,
    /// Current working directory of the shell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Foreground command name (`claude`, `nvim`), or `None` at the prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    /// Normalized Spaces status word from OSC 7501 (`working`, `waiting`,
    /// `done`, `idle`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Monotonic revision bumped on status updates so repeated explicit `done`
    /// reports start a new turn.
    #[serde(default)]
    pub status_rev: u64,
}

/// Inputs for `open`: creating a new terminal inside a space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenRequest {
    pub space_id: String,
    pub space_label: String,
    /// Spaces tab number on the monitor, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<u8>,
    /// Custom tab name, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_label: Option<String>,
    /// Opaque token of an existing terminal already on this tab when opening a
    /// split alongside it (`None` when starting a new tab).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_token: Option<String>,
    pub dir: PathBuf,
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub env: Vec<(String, String)>,
}

/// Result of `open`: the opaque terminal token to attach to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenResponse {
    pub token: String,
}

/// Inputs for `alive`: checking whether a saved terminal token still lives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AliveRequest {
    pub token: String,
}

/// Inputs for `rename_space`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameSpaceRequest {
    pub space_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Inputs for `rename_tab`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameTabRequest {
    pub space_id: String,
    pub tab: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Opaque tokens of this provider's live terminals currently on `tab`.
    #[serde(default)]
    pub tokens: Vec<String>,
}

/// Inputs for `close_space`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseSpaceRequest {
    pub space_id: String,
}

/// Inputs for `close_terminal`: closing one live terminal on the provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseTerminalRequest {
    pub token: String,
}

/// Inputs for `place`: assigning or moving a live terminal to a space and tab.
/// Called both when a terminal moves between spaces/tabs and after Spaces
/// adopts a remotely created terminal into a space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaceRequest {
    pub token: String,
    pub space_id: String,
    pub space_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_label: Option<String>,
    /// Opaque token of an existing terminal on the destination tab to group
    /// alongside (`None` starts a new tab when the provider models tabs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_token: Option<String>,
}

/// A live terminal or session returned by `list` (`space attach --list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedItem {
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// One live terminal announced by `space-session-<name> watch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveTerminal {
    /// Opaque provider token for this terminal.
    pub token: String,
    /// Spaces `space_id` if the provider already knows which space owns it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    /// Another live terminal's token in the same space (groups terminals of a
    /// remotely created space before Spaces assigns a `space_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_space_as: Option<String>,
    /// Another live terminal's token on the same tab (tiles panes added to an
    /// existing remote tab onto the same desktop tab).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_tab_as: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<PathBuf>,
}

/// One newline-delimited JSON event printed by `space-session-<name> watch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WatchEvent {
    /// A live terminal exists or updated its space/tab placement on the provider.
    TerminalUp(LiveTerminal),
    /// A terminal exited or was destroyed on the provider.
    TerminalDown { token: String },
    /// End of the initial connect/reconnect burst of `TerminalUp` events.
    Ready,
}

/// One JSON RPC request sent on stdin to `space-session-<name> rpc`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequest {
    pub version: u32,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// One JSON RPC response written on stdout by `space-session-<name> rpc`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl RpcResponse {
    pub fn ok(result: Value) -> Self {
        Self {
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            result: None,
            error: Some(error.into()),
        }
    }
}
