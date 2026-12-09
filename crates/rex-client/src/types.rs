//! Typed Rex control API models and errors (`rex.control.v1`, revision 23+).

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Structured RPC error returned by the Rex server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    pub method: String,
    pub code: String,
    pub status: u16,
    pub message: String,
}

impl ApiError {
    pub fn is_not_found(&self) -> bool {
        self.status == 404
            || matches!(
                self.code.as_str(),
                "not_found" | "session_not_found" | "block_not_found" | "window_not_found"
            )
    }

    pub fn is_session_not_found(&self) -> bool {
        self.code == "session_not_found" || (self.status == 404 && self.message.contains("session"))
    }

    pub fn is_conflict(&self) -> bool {
        self.status == 409 || self.code == "conflict"
    }

    pub fn is_bad_request(&self) -> bool {
        self.status == 400 || self.code == "bad_request"
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.status != 0 {
            write!(
                f,
                "Rex {} failed ({} {}): {}",
                self.method, self.status, self.code, self.message
            )
        } else {
            write!(
                f,
                "Rex {} failed ({}): {}",
                self.method, self.code, self.message
            )
        }
    }
}

impl std::error::Error for ApiError {}

/// Server handshake reply from `rex.control.v1` `welcome`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Welcome {
    pub protocol: String,
    pub api_revision: u32,
    pub client_id: Option<String>,
    pub reconnect_token: Option<String>,
    pub resumed: bool,
}

/// Summary of one Rex session from `session.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RexSession {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Summary of one live shell block inside a Rex session view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewBlock {
    pub block_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_label: Option<String>,
}

/// A session made by [`RexControl::create_session`](crate::RexControl::create_session).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSession {
    pub session_id: String,
    /// The shell block in its first window, when it was made with one.
    pub block_id: Option<String>,
}

/// Options for launching a `com.superlogical.terminal.shell` block.
#[derive(Debug, Clone, Default)]
pub struct ShellBlockOptions<'a> {
    pub cwd: Option<&'a Path>,
    pub command: &'a [String],
    pub interactive: bool,
    pub env: &'a [(&'a str, &'a str)],
}

/// Process description returned by `com.superlogical.terminal.process`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct ProcessInfo {
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
}

/// Typed response from `com.superlogical.terminal.process`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct BlockProcess {
    #[serde(default)]
    pub child: Option<ProcessInfo>,
    #[serde(default)]
    pub foreground: Option<ProcessInfo>,
}

/// One status record returned by `com.superlogical.terminal.program_status`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct ProgramStatusRecord {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub msg: Option<String>,
}
